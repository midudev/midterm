//! Frame building: panes, blocks, tabs, search bar, and command palette.

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Rgb};
use alacritty_terminal::Term;
use unicode_width::UnicodeWidthChar;

use crate::agents::Agent;
use crate::blocks::{self, LinkHit};
use crate::config::{Color, Theme};
use crate::font::{self, Fonts};
use crate::guard::MAX_ZEROWIDTH;
use crate::icons::Icon;
use crate::images::ImageStore;
use crate::layout::Rect;
use crate::palette::{Item, Palette};
use crate::pane::{Activity, Pane};
use crate::renderer::{Frame, Renderer, L_CURSOR, L_DECOR, L_PANE_UI, L_TERM, L_TOP, L_UI};
use crate::search::{self, Match, Needle};

pub struct Ctx<'a> {
    pub frame: &'a mut Frame,
    pub renderer: &'a mut Renderer,
    pub fonts: &'a mut Fonts,
    pub theme: &'a Theme,
    pub scale: f32,
    /// Streaming mode: text is displayed with secrets masked (see `redact`).
    pub redact: bool,
    /// Font ligatures enabled (`config.ligatures`, true by default).
    pub ligatures: bool,
}

impl Ctx<'_> {
    pub fn glyph(&mut self, layer: usize, c: char, style: u8, x: f32, y_top: f32, color: Color) {
        if let Some(g) = self.renderer.glyph(self.fonts, c, style) {
            self.frame.glyph(layer, &g, x, y_top + self.fonts.cell(style).baseline, color);
        }
    }

    /// Draws a line of text and returns the final x. With the system font (`font::UI`), each
    /// glyph snaps to an integer pixel even though advances may be fractional.
    pub fn text(&mut self, layer: usize, mut x: f32, y_top: f32, s: &str, color: Color, style: u8) -> f32 {
        let s = self.shown(s);
        for c in s.chars() {
            if c != ' ' {
                self.glyph(layer, c, style, x.round(), y_top, color);
            }
            x += self.fonts.advance(c, style);
        }
        x
    }

    /// Draws a line of text clipped to screen rows `band` and faded via `fade` (opacity per y;
    /// see `Frame::glyph_band`). Returns the final x.
    #[allow(clippy::too_many_arguments)]
    pub fn text_band(
        &mut self,
        layer: usize,
        mut x: f32,
        y_top: f32,
        s: &str,
        color: Color,
        style: u8,
        band: (f32, f32),
        fade: impl Fn(f32) -> f32,
    ) -> f32 {
        let s = self.shown(s);
        let baseline = y_top + self.fonts.cell(style).baseline;
        let step = self.scale.round().max(1.0);
        for c in s.chars() {
            if c != ' ' {
                if let Some(g) = self.renderer.glyph(self.fonts, c, style) {
                    self.frame.glyph_band(layer, &g, x.round(), baseline, color, band, step, &fade);
                }
            }
            x += self.fonts.advance(c, style);
        }
        x
    }

    /// `s` as displayed: with secrets masked when streaming mode is active.
    pub fn shown<'s>(&self, s: &'s str) -> std::borrow::Cow<'s, str> {
        if self.redact {
            crate::redact::mask(s)
        } else {
            std::borrow::Cow::Borrowed(s)
        }
    }

    /// Like `shown`, for the command in a permission dialog (see `redact::mask_command`).
    pub fn shown_command<'s>(&self, s: &'s str) -> std::borrow::Cow<'s, str> {
        if self.redact {
            crate::redact::mask_command(s)
        } else {
            std::borrow::Cow::Borrowed(s)
        }
    }

    /// The end of `s` that fits in `max`: in a text field, where the cursor is.
    pub fn tail<'s>(&self, s: &'s str, max: f32, style: u8) -> &'s str {
        let mut w = 0.0;
        let from = s.char_indices().rev().take_while(|(_, c)| {
            w += self.fonts.advance(*c, style);
            w <= max
        });
        &s[from.last().map_or(s.len(), |(i, _)| i)..]
    }

    /// Truncates `s` with "…" so it does not exceed `max` pixels in the font for `style`.
    /// Secrets are masked first: a truncated key might leave a fragment that is no longer
    /// recognized.
    pub fn fit(&self, s: &str, max: f32, style: u8) -> String {
        let s = self.shown(s);
        let s = s.as_ref();
        if self.text_width_in(s, style) <= max {
            return s.to_string();
        }
        let room = max - self.fonts.advance('…', style);
        let mut out = String::new();
        let mut w = 0.0;
        for c in s.chars() {
            w += self.fonts.advance(c, style);
            if w > room {
                break;
            }
            out.push(c);
        }
        out.truncate(out.trim_end().len());
        out.push('…');
        out
    }

    /// Like `fit`, but keeps the trailing end (what is currently being typed).
    pub fn fit_tail(&self, s: &str, max: f32, style: u8) -> String {
        let s = self.shown(s);
        let s = s.as_ref();
        if self.text_width_in(s, style) <= max {
            return s.to_string();
        }
        let start = self.tail_start(s, max - self.fonts.advance('…', style), style);
        let mut out = String::with_capacity('…'.len_utf8() + s.len() - start);
        out.push('…');
        out.push_str(&s[start..]);
        out
    }

    /// Byte offset where the trailing slice of `s` that fits in `room` starts. Scans only as far
    /// back as fits, not the whole string.
    pub fn tail_start(&self, s: &str, room: f32, style: u8) -> usize {
        let (mut start, mut w) = (s.len(), 0.0);
        for (i, c) in s.char_indices().rev() {
            w += self.fonts.advance(c, style);
            if w > room {
                break;
            }
            start = i;
        }
        start
    }

    /// Draws a line starting at `l`; if it overflows `r`, the trailing end fades out at `r`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_fade(&mut self, layer: usize, l: f32, r: f32, y_top: f32, s: &str, color: Color, style: u8) {
        self.text_slide(layer, l, r, y_top, s, color, style, 0.0);
    }

    /// How many pixels `s` overflows between `l` and `r` (0 if it fits).
    pub fn text_overflow(&self, l: f32, r: f32, s: &str, style: u8) -> f32 {
        (self.text_width_in(&self.shown(s), style) - (r - l)).max(0.0)
    }

    /// Like `text_fade`, shifted `shift` pixels left (from 0 to `text_overflow`) to reveal the
    /// rest: the leading edge fades against `l` and the trailing edge fades against `r` while
    /// text remains hidden. Each fade is at most as wide as the hidden text on that side so it
    /// grows and shrinks smoothly with the scroll offset instead of popping in.
    #[allow(clippy::too_many_arguments)]
    pub fn text_slide(
        &mut self,
        layer: usize,
        l: f32,
        r: f32,
        y_top: f32,
        s: &str,
        color: Color,
        style: u8,
        shift: f32,
    ) {
        let s = self.shown(s);
        let s = s.as_ref();
        let w = self.text_width_in(s, style);
        let over = (w - (r - l)).max(0.0);
        if over <= 0.0 {
            self.text(layer, l, y_top, s, color, style);
            return;
        }
        let cell = self.fonts.cell(style);
        let shift = shift.clamp(0.0, over);
        let fade_w = (2.5 * cell.w).min((r - l) / 3.0).max(1.0);
        let (fl, fr) = (fade_w.min(shift), fade_w.min(over - shift));
        let side = |d: f32, w: f32| if w < 0.5 { 1.0 } else { (d / w).clamp(0.0, 1.0) };
        let fade = |x: f32| side(x - l, fl).min(side(r - x, fr));
        let baseline = y_top + cell.baseline;
        let mut x = (l - shift).round();
        for c in s.chars() {
            let adv = self.fonts.advance(c, style);
            if c != ' ' && x + adv > l && x < r {
                if let Some(g) = self.renderer.glyph(self.fonts, c, style) {
                    self.frame.glyph_fade(layer, &g, x.round(), baseline, color, fade);
                }
            }
            x += adv;
        }
    }

    /// Rotated text read top-to-bottom (top of letters facing right). The line spans from `x` to
    /// `x` plus the font height for `style`; returns the final y.
    pub fn text_down(&mut self, layer: usize, x: f32, mut y: f32, s: &str, color: Color, style: u8) -> f32 {
        let cell = self.fonts.cell(style);
        let baseline_x = (x + cell.h - cell.baseline).round();
        let s = self.shown(s);
        for c in s.chars() {
            if c != ' ' {
                if let Some(g) = self.renderer.glyph(self.fonts, c, style) {
                    self.frame.glyph_rotated(layer, &g, baseline_x, y.round(), color);
                }
            }
            y += self.fonts.advance(c, style);
        }
        y
    }

    pub fn text_width(&self, s: &str) -> f32 {
        self.text_width_in(s, font::REGULAR)
    }

    /// Width of `s` in the font for `style` (small with `font::SMALL`, system font with
    /// `font::UI`).
    pub fn text_width_in(&self, s: &str, style: u8) -> f32 {
        s.chars().map(|c| self.fonts.advance(c, style)).sum()
    }

    pub fn rect(&mut self, layer: usize, r: Rect, c: Color) {
        self.frame.rect(layer, r.x, r.y, r.w, r.h, c);
    }

    pub fn rounded(&mut self, layer: usize, r: Rect, radius: f32, c: Color) {
        self.frame.rounded(layer, r.x, r.y, r.w, r.h, radius, c);
    }

    pub fn border(&mut self, layer: usize, r: Rect, t: f32, c: Color) {
        self.frame.rect(layer, r.x, r.y, r.w, t, c);
        self.frame.rect(layer, r.x, r.y + r.h - t, r.w, t, c);
        self.frame.rect(layer, r.x, r.y + t, t, r.h - 2.0 * t, c);
        self.frame.rect(layer, r.x + r.w - t, r.y + t, t, r.h - 2.0 * t, c);
    }
}

/// Metrics for shortcut keycaps, derived from the font's cap height.
struct KeyMetrics {
    /// Side length of each keycap (square).
    side: f32,
    gap: f32,
    cap: f32,
    icon: u32,
    /// Letter font: terminal font, or its small variant for small keycaps.
    style: u8,
}

impl Ctx<'_> {
    /// `style`: `font::REGULAR` (standard keycaps) or `font::SMALL` (small keycaps).
    fn key_metrics(&mut self, style: u8) -> KeyMetrics {
        let ch = self.fonts.cell(style).h;
        let cap = self.renderer.glyph(self.fonts, 'H', style).map(|g| g.top).unwrap_or((ch * 0.6).round());
        let side = (cap * 1.8).round();
        // Matching the keycap's parity centers the icon on integer pixels.
        let mut icon = (cap * 1.5).round();
        if (side - icon) % 2.0 != 0.0 {
            icon += 1.0;
        }
        let gap = if style & font::SMALL != 0 { 2.5 } else { 3.0 };
        KeyMetrics { side, gap: (gap * self.scale).round(), cap, icon: icon as u32, style }
    }

    /// Width of a keycap: single-character keys are square; named keys ("esc") widen to fit
    /// their word.
    fn key_width(&self, m: &KeyMetrics, key: &str) -> f32 {
        if key.chars().nth(1).is_none() {
            m.side
        } else {
            (self.text_width_in(key, KEY_NAME) + m.cap * 1.3).round().max(m.side)
        }
    }

    fn keys_width_with(&self, m: &KeyMetrics, keys: &str) -> f32 {
        let mut total = 0.0;
        let mut n = 0usize;
        for k in key_names(keys) {
            total += self.key_width(m, k);
            n += 1;
        }
        if n == 0 {
            0.0
        } else {
            total + (n - 1) as f32 * m.gap
        }
    }

    /// Width of a shortcut rendered with `keys`.
    pub fn keys_width(&mut self, keys: &str) -> f32 {
        self.keys_width_in(keys, font::REGULAR)
    }

    /// Width of a shortcut rendered with `keys_in` using the same `style`.
    pub fn keys_width_in(&mut self, keys: &str, style: u8) -> f32 {
        let keys = crate::os::key_caps(keys);
        let m = self.key_metrics(style);
        self.keys_width_with(&m, &keys)
    }

    /// Draws a shortcut ("⇧⌘D", "esc") as a row of keycaps ending at `right`, vertically
    /// centered at `mid_y`. Keycaps are opaque; `bg` is the color underneath them.
    /// Modifiers and arrows are drawn as icons; a lowercase word ("esc", "tab") is a single
    /// named keycap; everything else is a glyph centered on the cap.
    pub fn keys(&mut self, layer: usize, keys: &str, right: f32, mid_y: f32, bg: Color, fg: Color) {
        self.keys_in(layer, keys, right, mid_y, bg, fg, font::REGULAR);
    }

    /// Like `keys`, sizing keycaps according to `style` (`font::SMALL` for tooltips).
    #[allow(clippy::too_many_arguments)]
    pub fn keys_in(&mut self, layer: usize, keys: &str, right: f32, mid_y: f32, bg: Color, fg: Color, style: u8) {
        // Adapt to this platform's keycaps (on Linux, Ctrl+Shift stands in for ⌘).
        let keys = &*crate::os::key_caps(keys);
        let m = self.key_metrics(style);
        let theme = self.theme;
        let line = (self.scale * 0.5).round().max(1.0);
        let edge = bg.mix(theme.fg, if theme.dark { 0.15 } else { 0.17 });
        let fill = bg.mix(theme.fg, if theme.dark { 0.07 } else { 0.035 });
        let radius = (m.side * 0.22).round();
        let y = (mid_y - m.side / 2.0).round();
        // Letters, digits, and low punctuation share a common baseline (centered cap height).
        let baseline = (y + (m.side + m.cap) / 2.0).round();
        let mut x = (right - self.keys_width_with(&m, keys)).round();
        for key in key_names(keys) {
            let w = self.key_width(&m, key);
            let r = Rect::new(x, y, w, m.side);
            self.rounded(layer, r, radius, edge);
            // Slightly thicker bottom border gives a raised keycap look.
            let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 3.0 * line);
            self.rounded(layer, inner, radius - line, fill);
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                // Glyph by glyph rather than `text`: key names are never redacted. Centered
                // vertically by x-height, which covers all of their ink.
                let xh = self.renderer.glyph(self.fonts, 'x', KEY_NAME).map(|g| g.top).unwrap_or(m.cap * 0.7);
                let top = (y + (m.side + xh) / 2.0).round() - self.fonts.cell(KEY_NAME).baseline;
                let mut tx = x + (w - self.text_width_in(key, KEY_NAME)) / 2.0;
                for c in key.chars() {
                    self.glyph(layer, c, KEY_NAME, tx.round(), top, fg);
                    tx += self.fonts.advance(c, KEY_NAME);
                }
                x += w + m.gap;
                continue;
            };
            if let Some(icon) = Icon::for_key(c) {
                if let Some(g) = self.renderer.icon(icon, m.icon) {
                    let o = ((m.side - m.icon as f32) / 2.0).round();
                    self.frame.glyph(layer, &g, x + o, y + o, fg);
                }
            } else if let Some(g) = self.renderer.glyph(self.fonts, c, m.style) {
                let gx = (x + (m.side - g.w) / 2.0 - g.left).round();
                // Symbols that are neither alphanumeric nor low punctuation (+ - =) are centered
                // by their ink bounds.
                let baseline = if c.is_alphanumeric() || ",.;:'`[]()".contains(c) {
                    baseline
                } else {
                    (y + (m.side - g.h) / 2.0 + g.top).round()
                };
                self.frame.glyph(layer, &g, gx, baseline, fg);
            }
            x += w + m.gap;
        }
    }
}

/// Font for named keys ("esc"): small system font, like on a Mac keyboard. The terminal font
/// filled the entire keycap.
const KEY_NAME: u8 = font::UI | font::SMALL;

/// Splits a shortcut into keycaps: each character is one key, except a lowercase word ("esc",
/// "tab") is a single named key. Spaces separate individual keys ("n p").
fn key_names(keys: &str) -> impl Iterator<Item = &str> {
    let mut rest = keys;
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches(' ');
        let c = rest.chars().next()?;
        let word = rest.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(rest.len());
        let n = if word >= 2 { word } else { c.len_utf8() };
        let (key, tail) = rest.split_at(n);
        rest = tail;
        Some(key)
    })
}

pub fn truncate(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > max {
            out.pop();
            out.push('…');
            return out;
        }
        w += cw;
        out.push(c);
    }
    out
}

/// Color used by zsh integration for inline autosuggestions (`_midterm_sug_style` in
/// `midterm.zsh`). Rendered as semi-transparent text only on the active prompt; anything left
/// behind on a line aborted with ⌃C is hidden.
pub const GHOST: AnsiColor = AnsiColor::Spec(Rgb { r: 0x7e, g: 0x7e, b: 0x7f });
const GHOST_ALPHA: f32 = 0.4;

pub(crate) fn resolve(c: AnsiColor, theme: &Theme, colors: &Colors) -> Color {
    match c {
        AnsiColor::Spec(rgb) => Color::from_rgb(rgb),
        AnsiColor::Indexed(i) => colors[i as usize].map(Color::from_rgb).unwrap_or_else(|| theme.indexed(i)),
        AnsiColor::Named(n) => {
            if let Some(rgb) = colors[n] {
                return Color::from_rgb(rgb);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => theme.fg,
                NamedColor::Background => theme.bg,
                NamedColor::Cursor => theme.cursor,
                NamedColor::DimForeground => theme.fg.mix(theme.bg, 0.35),
                n if (n as usize) < 16 => theme.ansi[n as usize],
                n => {
                    let base = n as usize - NamedColor::DimBlack as usize;
                    theme.ansi[base.min(7)].mix(theme.bg, 0.35)
                },
            }
        },
    }
}

/// Color used when answering OSC 10/11/12/4 color queries.
pub fn query_color(index: usize, theme: &Theme, colors: &Colors) -> Color {
    if let Some(rgb) = colors[index] {
        return Color::from_rgb(rgb);
    }
    match index {
        0..=255 => theme.indexed(index as u8),
        256 => theme.fg,
        257 => theme.bg,
        258 => theme.cursor,
        _ => theme.fg,
    }
}

pub struct Search {
    pub pane: usize,
    pub query: String,
    pub opts: search::SearchOptions,
    pub needle: Option<Needle>,
    pub current: Option<Match>,
    /// Total matches across the pane (up to `SEARCH_CAP`).
    pub count: usize,
    /// 1-based position of `current` among matches, from top to bottom.
    pub index: Option<usize>,
    /// Button currently under the mouse pointer.
    pub hover: Option<SearchButton>,
}

/// Maximum number of matches counted by search.
pub const SEARCH_CAP: usize = 10_000;

impl Search {
    pub fn new(pane: usize) -> Search {
        Search {
            pane,
            query: String::new(),
            opts: search::SearchOptions::default(),
            needle: None,
            current: None,
            count: 0,
            index: None,
            hover: None,
        }
    }

    /// Counts all matches in the pane and locates the current match among them.
    pub fn recount<T>(&mut self, term: &Term<T>) {
        self.count = 0;
        self.index = None;
        let Some(needle) = &self.needle else { return };
        let start = Point::new(term.topmost_line(), Column(0));
        let end = Point::new(term.bottommost_line(), term.last_column());
        let current = self.current.as_ref().map(|m| *m.start());
        let (mut count, mut index) = (0, None);
        search::each(term, needle, start, end, &mut |m| {
            count += 1;
            if Some(*m.start()) == current {
                index = Some(count);
            }
            count < SEARCH_CAP
        });
        self.count = count;
        self.index = index;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchButton {
    /// Toggle strict case sensitivity (`Aa`).
    Case,
    /// Toggle whole-word matching (`ab`).
    WholeWord,
    /// Toggle regular expression matching (`.*`).
    Regex,
    /// Match above.
    Prev,
    /// Match below.
    Next,
    Close,
}

pub struct PaneDraw<'a> {
    pub rect: Rect,
    pub pad: f32,
    pub focused: bool,
    pub window_focused: bool,
    pub dim: bool,
    pub search: Option<&'a mut Search>,
    pub hovered_block: Option<u64>,
    pub link: Option<&'a LinkHit>,
    pub preedit: Option<&'a str>,
    /// Highlighted prompt chip: the clickable chip under the cursor or whose menu is open.
    pub chip: Option<&'a Hyperlink>,
}

/// Flash highlight over a pane (when jumping to it): an accent-colored veil and border at
/// intensity `a` (0–1).
pub fn draw_flash(ctx: &mut Ctx, r: Rect, a: f32) {
    if a <= 0.0 {
        return;
    }
    let accent = ctx.theme.accent;
    ctx.rect(L_PANE_UI, r, accent.alpha(0.10 * a));
    let t = (2.0 * ctx.scale).round().max(1.0);
    ctx.border(L_PANE_UI, r, t, accent.alpha(0.85 * a));
}

/// Top-left corner of a pane's terminal grid, in pixels. Sub-row slack goes at the bottom unless
/// there is scrollback history: with history, content stays bottom-aligned (growing pulls lines
/// from scrollback at the top, shrinking pushes them back), so putting slack at the top lets
/// the bottom row track the edge pixel-by-pixel during resize instead of jumping row-by-row. A
/// freshly opened pane keeps its prompt at the top.
pub fn grid_origin<T>(term: &Term<T>, rect: Rect, pad: f32, cell_h: f32) -> (f32, f32) {
    let slack = if term.grid().history_size() > 0 {
        (rect.h - 2.0 * pad - term.screen_lines() as f32 * cell_h).max(0.0)
    } else {
        0.0
    };
    ((rect.x + pad).round(), (rect.y + pad + slack).round())
}

/// Full-width background bands and horizontal rules from TUI apps bleed to the card edges.
/// Detected directly from the row so they look consistent before agent detection and once
/// scrolled into history.
fn row_edges(row: &Row<Cell>) -> (Option<AnsiColor>, Option<char>) {
    let first = &row[Column(0)];
    let last = &row[Column(row.len() - 1)];
    let bg = (first.bg != AnsiColor::Named(NamedColor::Background)
        && first.bg == last.bg
        && row[..].iter().all(|c| c.bg == first.bg && !c.flags.contains(Flags::INVERSE)))
    .then_some(first.bg);
    let rule = (matches!(first.c, '─' | '━' | '═')
        && first.c == last.c
        && row[..].iter().all(|c| c.c == first.c && !c.flags.intersects(Flags::HIDDEN | Flags::INVERSE)))
    .then_some(first.c);
    (bg, rule)
}

/// Only the two side margins are painted. Text, cursor, selection, and mouse use the original cells.
fn draw_row_edges(ctx: &mut Ctx, row: &Row<Cell>, colors: &Colors, rect: Rect, ox: f32, y: f32) {
    let (bg, rule) = row_edges(row);
    if bg.is_none() && rule.is_none() {
        return;
    }
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let right = ox + row.len() as f32 * cw;
    let left_gap = ox - rect.x;
    let right_gap = rect.x + rect.w - right;
    // A connected mobile client may have set a different column count than fits here.
    if right_gap < 0.0 || right_gap > left_gap + cw {
        return;
    }
    for (x, w, col) in [(rect.x, left_gap, 0), (right, right_gap, row.len() - 1)] {
        if let Some(bg) = bg {
            ctx.frame.rect(L_TERM, x, y, w, ch, resolve(bg, ctx.theme, colors));
        }
        if let Some(c) = rule {
            let cell = &row[Column(col)];
            let mut fg = resolve(cell.fg, ctx.theme, colors);
            if cell.flags.contains(Flags::BOLD) && cell.fg == AnsiColor::Named(NamedColor::Foreground) {
                fg = resolve(AnsiColor::Named(NamedColor::BrightForeground), ctx.theme, colors);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.mix(resolve(cell.bg, ctx.theme, colors), 0.4);
            }
            let light = ctx.fonts.underline_h.max(ctx.scale.round());
            crate::boxdraw::draw(ctx.frame, L_TERM, c, x, y, w, ch, fg, light);
        }
    }
}

pub struct PaneDrawn {
    /// Cursor position (for the IME candidate window).
    pub cursor: Option<(f32, f32)>,
}

pub fn draw_pane(ctx: &mut Ctx, pane: &Pane, d: PaneDraw) -> PaneDrawn {
    let theme = ctx.theme;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    // Cleared right before reading the grid so chunks arriving before paint coalesce into a
    // single `Wakeup`, and hidden or folded panes do not wake the main thread.
    pane.dirty.store(false, std::sync::atomic::Ordering::Release);
    let shared = pane.shared.lock();
    // Agent launched from the home screen: keep the underlying shell hidden until it starts.
    if shared.veiled() {
        return PaneDrawn { cursor: None };
    }
    let term = &shared.term;
    let (ox, oy) = grid_origin(term, d.rect, d.pad, ch);
    let rows = term.screen_lines();
    let cols = term.columns();
    let history = term.history_size();
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let colors = content.colors;
    let mode = content.mode;
    let alt = mode.contains(TermMode::ALT_SCREEN);
    let above_lines = if alt { 0 } else { history.saturating_sub(offset as usize) };
    let body_top = d.rect.y + ctx.scale.round().max(1.0);
    let top_fade = if above_lines > 0 { Some(top_scroll_fade_band(d.rect, body_top, oy, d.pad, ch)) } else { None };
    // Streaming mode: cells containing secrets are skipped and covered with a pill.
    let secrets = if ctx.redact { crate::redact::grid(term) } else { crate::redact::Mask::default() };

    // Cursor
    let mut cursor_shape = content.cursor.shape;
    if cursor_shape != CursorShape::Hidden && (!d.focused || !d.window_focused) {
        cursor_shape = CursorShape::HollowBlock;
    }
    let mut cursor_pt = content.cursor.point;
    // Freshly opened pane with no prompt yet: place the cursor below the upcoming chip row so
    // it does not jump downward once the prompt renders.
    if shared.reserve_prompt && !alt && offset == 0 && cursor_pt == Point::default() {
        cursor_pt.line = Line(crate::pane::PROMPT_ROWS.min(rows - 1) as i32);
    }
    let cursor_row = cursor_pt.line.0 + offset;
    let cursor_visible = cursor_shape != CursorShape::Hidden && cursor_row >= 0 && (cursor_row as usize) < rows;
    let preedit_active = d.preedit.is_some_and(|p| !p.is_empty()) && d.focused;

    // Visible search matches.
    let mut matches: Vec<Match> = Vec::new();
    let mut current: Option<Match> = None;
    if let Some(s) = d.search {
        current = s.current.clone();
        if let Some(needle) = &s.needle {
            let start = Point::new(Line(-offset), Column(0));
            let end = Point::new(Line(rows as i32 - 1 - offset), Column(cols - 1));
            matches = search::within(term, needle, start, end, 500);
        }
    }

    let mut row_marks: Vec<Option<u64>> = vec![None; rows];
    let selection = content.selection;
    let live_prompt = if shared.at_prompt { shared.blocks.back().map(|b| b.id) } else { None };

    // Prompt chips (directory, branch, diff stats, and project tech logos). Borderless: just
    // their icon and text. They span their own row and part of the blank row below, so text on
    // that row shifts down to stay centered. Drawn before cells. The entire row shifts left by
    // `inset` so the leading space of each chip falls outside and the first icon aligns with
    // the cursor column on the row below.
    // The pane's first prompt fades in quickly (icon, logos, and text).
    let mut chips =
        if !alt && shared.integration { prompt_chips(term, offset, rows, cols, theme, colors) } else { vec![] };
    for row in chips.chunk_by_mut(|a, b| a.row == b.row) {
        let line = &term.grid()[Line(row[0].row as i32 - offset)];
        let spans = chip_spans(line, row.iter().map(|c| (c.start, c.end, c.split, chip_kind(&c.link))), ctx.fonts);
        for (c, span) in row.iter_mut().zip(spans) {
            c.span = span;
        }
    }
    let chip_alpha = pane.prompt_alpha();
    let mut row_dy = vec![0.0f32; rows];
    let mut row_dx = vec![0.0f32; rows];
    if !chips.is_empty() {
        let top = (ch * CHIP_TOP).round();
        let bottom = ch + (ch * CHIP_DROP).round();
        let dy = ((top + bottom - ch) / 2.0).round();
        let inset = (cw * CHIP_INSET).round();
        let icon_px = (cw * 1.7).min(ch).round() as u32;
        // Logos are solid fills: size them slightly smaller than stroke icons for equal visual weight.
        let logo_px = (cw * 1.7).min(ch * 0.74).round();
        // Diff counts in small font, aligned to the baseline of the surrounding text.
        let diff_y = dy + ctx.fonts.baseline - ctx.fonts.cell(DIFF_FONT).baseline;
        for c in chips.iter().filter(|c| !c.split) {
            row_dy[c.row] = dy;
            row_dx[c.row] = -inset;
            let row_y = oy + c.row as f32 * ch;
            let mid = row_y + (top + bottom) / 2.0;
            if d.chip == Some(&c.link) {
                let r = chip_hover_rect(ox + c.span.x, c.span.w, row_y, cw, ch);
                ctx.rounded(L_TERM, r, (r.h * 0.3).round(), theme.fg.alpha(0.08 * chip_alpha));
            }
            // Each two-cell slot starts after the chip's leading space.
            let slot = |i: usize| (ox + c.span.x + (3 * i) as f32 * cw).round();
            let mut x = slot(0);
            for (i, (s, color)) in c.diff.iter().enumerate() {
                if i > 0 {
                    x += diff_gap(ctx.fonts);
                }
                x = ctx.text(L_TERM, x, (row_y + diff_y).round(), s, color.alpha(chip_alpha), DIFF_FONT);
            }
            if let Some((icon, color)) = c.icon {
                if let Some(g) = ctx.renderer.icon(icon, icon_px) {
                    ctx.frame.glyph(L_TERM, &g, slot(0), (mid - icon_px as f32 / 2.0).round(), color.alpha(chip_alpha));
                }
            }
            // Tech logos, one per slot with a one-cell gap between them. Monochrome marks use
            // the foreground text color.
            for (i, tech) in c.techs.iter().enumerate() {
                let Some(tech) = *tech else { continue };
                let x = (slot(i) + (2.0 * cw - logo_px) / 2.0).round();
                let y = (mid - logo_px / 2.0).round();
                let (ink, own) = ctx.renderer.tech_logo(tech, logo_px as u32);
                if let Some(g) = ink {
                    ctx.frame.glyph(L_TERM, &g, x, y, theme.fg.alpha(0.85 * chip_alpha));
                }
                if let Some(g) = own {
                    ctx.frame.glyph(L_TERM, &g, x, y, theme.fg.alpha(chip_alpha));
                }
            }
        }
    }

    // When scrollback exists above and there is space above the first row (`pad` + `grid_origin`
    // slack), peek the immediately preceding history lines clipped to the top edge so the
    // scroll fade blends them seamlessly without a hard cut or black gap.
    if let Some((fade_y, _)) = top_fade {
        let gap = (oy - fade_y).max(0.0);
        if !ctx.redact && gap > 0.0 {
            let peek = ((gap / ch).ceil() as usize).min(above_lines);
            draw_peek_rows(ctx, term, colors, selection, d.rect, fade_y, ox, oy, offset, peek);
        }
    }

    for r in 0..rows {
        draw_row_edges(ctx, &term.grid()[Line(r as i32 - offset)], colors, d.rect, ox, oy + r as f32 * ch);
    }

    // Grid cells, chips, and search matches are all ordered by (row, column).
    let mut matches = matches.as_slice();
    let mut chip_cells = chips.iter().peekable();
    let plain_fg = resolve(AnsiColor::Named(NamedColor::Foreground), theme, colors);
    let plain_grid = !ctx.redact && selection.is_none() && matches.is_empty() && chips.is_empty();
    let mut liga_skip: (i32, usize) = (-1, 0);
    for ind in content.display_iter {
        let p = ind.point;
        let row = p.line.0 + offset;
        if row < 0 || row as usize >= rows {
            continue;
        }
        let cell: &Cell = ind.cell;
        // Plain text fast path: no chips, marks, attributes, or custom colors.
        // Cells needing richer rendering (or potential ligature starts) fall through to the full path.
        if plain_grid
            && !(row == liga_skip.0 && p.column.0 < liga_skip.1)
            && !(ctx.ligatures && crate::ligatures::is_starter(cell.c))
            && cell.extra.is_none()
            && cell.flags.difference(Flags::WRAPLINE).is_empty()
            && cell.fg == AnsiColor::Named(NamedColor::Foreground)
            && cell.bg == AnsiColor::Named(NamedColor::Background)
            && cell.c.is_ascii()
            && !(cursor_visible && p == cursor_pt)
        {
            if cell.c != ' ' && cell.c != '\t' {
                ctx.glyph(L_TERM, cell.c, font::REGULAR, ox + p.column.0 as f32 * cw, oy + row as f32 * ch, plain_fg);
            }
            continue;
        }
        if cell.extra.is_some() && row_marks[row as usize].is_none() {
            if let Some(l) = cell.hyperlink() {
                row_marks[row as usize] = crate::scanner::parse_mark(l.uri()).map(|(id, _)| id);
            }
        }
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let col = p.column.0;
        while matches.first().is_some_and(|m| *m.end() < p) {
            matches = &matches[1..];
        }
        let hit = matches.first().filter(|m| *m.start() <= p);
        // An empty cell with no background, selection, search match, or cursor draws nothing:
        // this is the common case and avoids resolving colors or styles.
        if cell.c == ' '
            && cell.bg == AnsiColor::Named(NamedColor::Background)
            && cell.extra.is_none()
            && cell.flags.difference(Flags::WRAPLINE).is_empty()
            && !(cursor_visible && p == cursor_pt)
            && !selection.is_some_and(|s| s.contains(p))
            && hit.is_none()
        {
            continue;
        }
        // Leftover cells of a split chip are not drawn (nor its text), and diff counts are
        // already drawn above. Chips following them shift left accordingly.
        while chip_cells.next_if(|c| (c.row, c.end) < (row as usize, col)).is_some() {}
        let mut shift = 0.0;
        if let Some(c) = chip_cells.peek().filter(|c| c.row == row as usize && c.start <= col) {
            if c.split || !c.diff.is_empty() {
                continue;
            }
            shift = c.span.shift;
        }
        let x = ox + col as f32 * cw + row_dx[row as usize] - shift;
        let y = oy + row as f32 * ch + row_dy[row as usize];
        let w = if cell.flags.contains(Flags::WIDE_CHAR) { 2.0 * cw } else { cw };

        let ghost = cell.fg == GHOST;
        let mut fg = if ghost { theme.fg.alpha(GHOST_ALPHA) } else { resolve(cell.fg, theme, colors) };
        let mut bg = resolve(cell.bg, theme, colors);
        let mut bg_default = cell.bg == AnsiColor::Named(NamedColor::Background);
        if cell.flags.contains(Flags::BOLD) && cell.fg == AnsiColor::Named(NamedColor::Foreground) {
            fg = resolve(AnsiColor::Named(NamedColor::BrightForeground), theme, colors);
        }
        if cell.flags.contains(Flags::DIM) {
            fg = fg.mix(bg, 0.4);
        }
        if row_dy[row as usize] > 0.0 {
            fg = fg.alpha(chip_alpha);
        }
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
            bg_default = false;
        }
        if selection.is_some_and(|s| s.contains(p)) {
            bg = theme.selection;
            bg_default = false;
        }
        if let Some(m) = hit {
            let is_current = current.as_ref().is_some_and(|c| c == m);
            bg = if is_current { theme.search_current } else { theme.search_match };
            if is_current {
                fg = Color::rgb(0, 0, 0);
            }
            bg_default = false;
        }
        let is_cursor = cursor_visible && p == cursor_pt;
        if !bg_default {
            ctx.frame.rect(L_TERM, x, y, w, ch, bg);
        }
        // The block cursor lives on its own layer over the cell with its text in cursor_text
        // color, so blinking only needs to show/hide that layer (see `Frame::blink`).
        let block = is_cursor && cursor_shape == CursorShape::Block && !preedit_active;
        if block {
            ctx.frame.rect(L_CURSOR, x, y, w, ch, theme.cursor);
            ctx.frame.cursor_cell = Some([x, y, w, ch]);
        }

        let hidden = cell.flags.contains(Flags::HIDDEN)
            || secrets.hides(row as usize, col)
            || (ghost && (live_prompt.is_none() || row_marks[row as usize] != live_prompt));
        let inks = [(L_TERM, L_DECOR, fg), (L_CURSOR, L_CURSOR, theme.cursor_text)];
        for &(text, decor, fg) in &inks[..if block { 2 } else { 1 }] {
            let drawn_box = !hidden
                && crate::boxdraw::is_special(cell.c)
                && crate::boxdraw::draw(
                    ctx.frame,
                    text,
                    cell.c,
                    x,
                    y,
                    w,
                    ch,
                    fg,
                    ctx.fonts.underline_h.max(ctx.scale.round()),
                );
            if !hidden && !drawn_box && cell.c != ' ' && cell.c != '\t' {
                let mut style = font::REGULAR;
                if cell.flags.contains(Flags::BOLD) {
                    style |= font::BOLD;
                }
                if cell.flags.contains(Flags::ITALIC) {
                    style |= font::ITALIC;
                }
                let skipped = row == liga_skip.0 && col < liga_skip.1;
                let mut drew_ligature = skipped;
                if !skipped && ctx.ligatures && !block && text == L_TERM && crate::ligatures::is_starter(cell.c) {
                    let grid_row = &term.grid()[p.line];
                    let style_mask = Flags::BOLD | Flags::ITALIC | Flags::DIM | Flags::INVERSE | Flags::HIDDEN;
                    let base_flags = cell.flags & style_mask;
                    let mut chars = [cell.c, ' ', ' ', ' '];
                    let mut count = 1usize;
                    while count < 4 && col + count < cols {
                        let next_pt = Point::new(p.line, Column(col + count));
                        if (cursor_visible && next_pt == cursor_pt)
                            || selection.is_some_and(|s| s.contains(next_pt))
                            || secrets.hides(row as usize, col + count)
                        {
                            break;
                        }
                        let next_cell = &grid_row[Column(col + count)];
                        if next_cell.fg != cell.fg
                            || next_cell.bg != cell.bg
                            || (next_cell.flags & style_mask) != base_flags
                        {
                            break;
                        }
                        chars[count] = next_cell.c;
                        count += 1;
                    }
                    let matched = crate::ligatures::match_len(&chars[..count]);
                    if matched >= 2 {
                        if let Some(lg) = ctx.renderer.ligature(ctx.fonts, &chars[..matched], style) {
                            ctx.frame.glyph(text, &lg, x, y + ctx.fonts.cell(style).baseline, fg);
                            liga_skip = (row, col + matched);
                            drew_ligature = true;
                        }
                    }
                }
                if !drew_ligature {
                    ctx.glyph(text, cell.c, style, x, y, fg);
                    if let Some(zw) = cell.zerowidth() {
                        for &z in zw.iter().take(MAX_ZEROWIDTH) {
                            ctx.glyph(text, z, style, x, y, fg);
                        }
                    }
                }
            }

            let ul = cell.flags.intersects(Flags::ALL_UNDERLINES);
            if ul && !hidden {
                let uc = cell.underline_color().map(|c| resolve(c, theme, colors)).unwrap_or(fg);
                let uy = y + ctx.fonts.underline_y;
                let uh = ctx.fonts.underline_h;
                if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
                    ctx.frame.rect(decor, x, uy, w, uh, uc);
                    ctx.frame.rect(decor, x, uy - 2.0 * uh, w, uh, uc);
                } else if cell.flags.contains(Flags::UNDERCURL) {
                    let n = w as i32;
                    for i in 0..n {
                        let t = (i as f32 / (cw / 2.0) * std::f32::consts::PI).sin();
                        ctx.frame.rect(decor, x + i as f32, uy + (t * uh).round() - uh, 1.0, uh, uc);
                    }
                } else if cell.flags.intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
                    let step = if cell.flags.contains(Flags::DOTTED_UNDERLINE) { 2.0 * uh } else { cw / 2.0 };
                    let mut i = 0.0;
                    while i < w {
                        ctx.frame.rect(decor, x + i, uy, (step / 2.0).max(1.0), uh, uc);
                        i += step;
                    }
                } else {
                    ctx.frame.rect(decor, x, uy, w, uh, uc);
                }
            }
            if cell.flags.contains(Flags::STRIKEOUT) && !hidden {
                ctx.frame.rect(decor, x, y + ctx.fonts.strike_y, w, ctx.fonts.underline_h, fg);
            }
        }
    }

    for (row, c0, c1) in secrets.runs() {
        let x = ox + c0 as f32 * cw + row_dx[row];
        let y = oy + row as f32 * ch + row_dy[row];
        let w = (c1 + 1 - c0) as f32 * cw;
        let h = (ch * 0.62).round();
        let r = Rect::new((x + cw * 0.1).round(), (y + (ch - h) / 2.0).round(), (w - cw * 0.2).round().max(1.0), h);
        ctx.rounded(L_TERM, r, (h * 0.3).round(), theme.fg.alpha(if theme.dark { 0.24 } else { 0.2 }));
    }

    // Link under the mouse pointer (with ⌘ held).
    if let Some(link) = d.link {
        let row = link.line + offset;
        if row >= 0 && (row as usize) < rows {
            let y = oy + row as f32 * ch + ctx.fonts.underline_y;
            let y = y + row_dy[row as usize];
            let x = ox + link.start as f32 * cw + row_dx[row as usize];
            let w = (link.end + 1 - link.start) as f32 * cw;
            ctx.frame.rect(L_DECOR, x, y, w, ctx.fonts.underline_h.max(1.0), theme.accent);
        }
    }

    if !shared.images.is_empty() && !ctx.redact {
        for row in 0..rows {
            let line = Line(row as i32 - offset);
            if line < term.topmost_line() || line > term.bottommost_line() {
                continue;
            }
            let (x, y) = (ox + row_dx[row], oy + row as f32 * ch + row_dy[row]);
            draw_image_row(ctx, &shared.images, term, line, (x, y));
        }
    }

    // Non-block cursor shapes.
    let mut cursor_px = None;
    if cursor_visible {
        let cell = &term.grid()[cursor_pt];
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let x = ox + cursor_pt.column.0 as f32 * cw;
        let y = oy + cursor_row as f32 * ch;
        let w = if wide { 2.0 * cw } else { cw };
        let t = (1.0 * ctx.scale).max(1.0).round();
        cursor_px = Some((x, y));
        let color = theme.cursor;
        match cursor_shape {
            CursorShape::Beam => ctx.frame.rect(L_CURSOR, x, y, (2.0 * ctx.scale).round(), ch, color),
            CursorShape::Underline => ctx.frame.rect(L_CURSOR, x, y + ch - 2.0 * t, w, 2.0 * t, color),
            CursorShape::HollowBlock => ctx.border(L_DECOR, Rect::new(x, y, w, ch), t, theme.cursor),
            _ => {},
        }
        if matches!(cursor_shape, CursorShape::Beam | CursorShape::Underline) {
            ctx.frame.cursor_cell = Some([x, y, w, ch]);
        }
        if preedit_active {
            let text = d.preedit.unwrap_or_default();
            let tw = ctx.text_width(text);
            ctx.frame.rect(L_PANE_UI, x, y, tw, ch, theme.bg);
            ctx.text(L_PANE_UI, x, y, text, theme.fg, font::REGULAR);
            ctx.frame.rect(L_PANE_UI, x, y + ch - t, tw, t, theme.fg);
        }
    }

    // Command blocks: separators, errors, selection, and hover metadata.
    if !alt && shared.integration {
        let mut owner: Vec<Option<u64>> = vec![None; rows];
        // With no scroll offset and no visible marks, none exist down to the bottom of the grid.
        let clear_below = offset == 0 && row_marks.iter().all(Option::is_none);
        let above = blocks::mark_above_cached(term, -offset, 5000, &shared.above_hint, clear_below);
        let mut carry = above;
        let sep = ctx.scale.round().max(1.0);
        // Where each block starts relative to its first row. On the blank row above prompt
        // chips, the separator drops midway between the previous output and the chips.
        let mut cut = vec![0.0f32; rows + 1];
        for r in 0..rows {
            if let Some(id) = row_marks[r] {
                let prev = if r == 0 { above } else { row_marks[r - 1] };
                let first_row = prev != Some(id);
                let nothing_above = r == 0 && above.is_none();
                if first_row && !nothing_above {
                    // First row of a block: horizontal separator above.
                    cut[r] = (ch * block_sep(term, Line(r as i32 - offset))).round();
                    let y = oy + r as f32 * ch + cut[r];
                    ctx.frame.rect(L_DECOR, d.rect.x, y - sep, d.rect.w, sep, theme.border);
                }
                carry = Some(id);
            }
            if (r as i32) <= cursor_row || cursor_row < 0 {
                owner[r] = carry;
            }
        }

        let bar_w = (2.0 * ctx.scale).round();
        let bar_x = (d.rect.x + (d.pad - bar_w) / 2.0).round().max(d.rect.x);
        let mut r = 0;
        while r < rows {
            let Some(id) = owner[r] else {
                r += 1;
                continue;
            };
            let mut e = r;
            while e + 1 < rows && owner[e + 1] == Some(id) {
                e += 1;
            }
            let y0 = oy + r as f32 * ch + cut[r];
            let h = oy + (e + 1) as f32 * ch + cut[e + 1] - y0;
            let info = shared.block(id);
            let failed = info.and_then(|b| b.exit).is_some_and(|c| c != 0);
            let selected = pane.selected_block == Some(id);
            // Block background tint (selected or failed), reused by the hover badge.
            let tint = if selected {
                Some((theme.accent, 0.10))
            } else if failed {
                Some((theme.error, if theme.dark { 0.09 } else { 0.06 }))
            } else {
                None
            };
            if let Some((c, a)) = tint {
                ctx.frame.rect(L_TERM, d.rect.x, y0, d.rect.w, h, c.alpha(a));
                ctx.frame.rect(L_DECOR, bar_x, y0, bar_w + ctx.scale, h, c);
            }
            let block_bg = tint.map_or(theme.bg, |(c, a)| theme.bg.mix(c, a));
            // Block details on hover (shown on its first row).
            if d.hovered_block == Some(id) && row_marks[r] == Some(id) {
                if let Some(b) = info {
                    let label = if b.running() {
                        crate::i18n::t(crate::i18n::S::BlockRunning).to_string()
                    } else if let Some(dur) = b.duration() {
                        let secs = dur.as_secs_f32();
                        let t = if secs < 1.0 {
                            format!("{} ms", (secs * 1000.0).round())
                        } else if secs < 60.0 {
                            format!("{secs:.1} s")
                        } else {
                            format!("{}m {}s", secs as u32 / 60, secs as u32 % 60)
                        };
                        match b.exit {
                            Some(0) | None => format!("✓ {t}"),
                            Some(code) => format!("✗ {code} · {t}"),
                        }
                    } else {
                        String::new()
                    };
                    if !label.is_empty() {
                        let tw = ctx.text_width(&label) + 2.0 * cw;
                        let bx = (d.rect.x + d.rect.w - d.pad - tw).max(ox);
                        let color = if failed { theme.error } else { theme.muted };
                        // Align with the chips rather than the blank separator row above them.
                        let lr = if cut[r] > 0.0 && r < e { r + 1 } else { r };
                        let ly = oy + lr as f32 * ch + row_dy[lr];
                        ctx.frame.rect(L_PANE_UI, bx, ly, tw, ch, block_bg);
                        ctx.text(L_PANE_UI, bx + cw, ly, &label, color, font::REGULAR);
                    }
                }
            }
            r = e + 1;
        }
    }

    // Top fade when scrollback exists above: signals scrollable history and avoids a hard cut
    // against the header.
    if let Some((fade_y, fade_h)) = top_fade {
        draw_top_scroll_fade(ctx, d.rect, fade_y, fade_h);
    }

    if d.dim {
        ctx.frame.rect(L_DECOR, d.rect.x, d.rect.y, d.rect.w, d.rect.h, theme.bg.alpha(0.38));
    }

    // Scrollbar: shown briefly after scrolling through history.
    let bar_alpha = pane.scrollbar_alpha();
    if !alt && history > 0 && bar_alpha > 0.0 {
        let s = ctx.scale;
        // Matches macOS thin overlay scrollbar: 6 pt wide, 2.5 pt from the edge.
        let (w, edge, m) = ((6.0 * s).round(), (2.5 * s).round(), (3.0 * s).round());
        let (track_y, track_h) = (d.rect.y + m, (d.rect.h - 2.0 * m).max(1.0));
        let total = (history + rows) as f32;
        let thumb_h = (track_h * rows as f32 / total).max(24.0 * s).min(track_h);
        let t = (history as f32 - offset as f32) / history as f32;
        let y = (track_y + (track_h - thumb_h) * t.clamp(0.0, 1.0)).round();
        let thumb = Rect::new(d.rect.x + d.rect.w - w - edge, y, w, thumb_h.round());
        ctx.rounded(L_PANE_UI, thumb, w / 2.0, theme.fg.alpha(0.3 * bar_alpha));
    }

    PaneDrawn { cursor: cursor_px }
}

/// Vertical band `(y0, h)` of the top scroll fade when history exists above: covers the gap
/// above the first row (`pad` + slack) and blends smoothly into it, staying steady across
/// resizes so text emerges without jumps.
fn top_scroll_fade_band(rect: Rect, body_top: f32, oy: f32, pad: f32, ch: f32) -> (f32, f32) {
    let avail = (rect.y + rect.h - body_top).max(0.0);
    let h = (pad + 1.35 * ch).min(avail * 0.32);
    let y0 = (oy - h).max(body_top);
    (y0, h.min((rect.y + rect.h - y0).max(0.0)))
}

/// Draws the `peek` history rows immediately above the first visible row, clipped to `clip_y`.
#[allow(clippy::too_many_arguments)]
fn draw_peek_rows<T>(
    ctx: &mut Ctx,
    term: &Term<T>,
    colors: &Colors,
    selection: Option<alacritty_terminal::selection::SelectionRange>,
    rect: Rect,
    clip_y: f32,
    ox: f32,
    oy: f32,
    offset: i32,
    peek: usize,
) {
    let clip_h = (rect.y + rect.h - clip_y).max(0.0);
    if peek == 0 || clip_h <= 0.0 {
        return;
    }
    let theme = ctx.theme;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let cols = term.columns();
    let grid = term.grid();
    let prev = ctx.frame.intersect_clip([rect.x, clip_y, rect.w, clip_h]);
    for k in 1..=peek {
        let line = Line(-offset - k as i32);
        let y = oy - k as f32 * ch;
        let row = &grid[line];
        draw_row_edges(ctx, row, colors, rect, ox, y);
        for col in 0..cols {
            let cell = &row[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let p = Point::new(line, Column(col));
            let selected = selection.is_some_and(|s| s.contains(p));
            if cell.c == ' '
                && cell.bg == AnsiColor::Named(NamedColor::Background)
                && cell.extra.is_none()
                && cell.flags.difference(Flags::WRAPLINE).is_empty()
                && !selected
            {
                continue;
            }
            let x = ox + col as f32 * cw;
            let w = if cell.flags.contains(Flags::WIDE_CHAR) { 2.0 * cw } else { cw };
            let ghost = cell.fg == GHOST;
            let mut fg = if ghost { theme.fg.alpha(GHOST_ALPHA) } else { resolve(cell.fg, theme, colors) };
            let mut bg = resolve(cell.bg, theme, colors);
            let mut bg_default = cell.bg == AnsiColor::Named(NamedColor::Background);
            if cell.flags.contains(Flags::BOLD) && cell.fg == AnsiColor::Named(NamedColor::Foreground) {
                fg = resolve(AnsiColor::Named(NamedColor::BrightForeground), theme, colors);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.mix(bg, 0.4);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                bg_default = false;
            }
            if selected {
                bg = theme.selection;
                bg_default = false;
            }
            if !bg_default {
                ctx.frame.rect(L_TERM, x, y, w, ch, bg);
            }
            let hidden = cell.flags.contains(Flags::HIDDEN) || ghost;
            let drawn_box = !hidden
                && crate::boxdraw::is_special(cell.c)
                && crate::boxdraw::draw(
                    ctx.frame,
                    L_TERM,
                    cell.c,
                    x,
                    y,
                    w,
                    ch,
                    fg,
                    ctx.fonts.underline_h.max(ctx.scale.round()),
                );
            if !hidden && !drawn_box && cell.c != ' ' && cell.c != '\t' {
                let mut style = font::REGULAR;
                if cell.flags.contains(Flags::BOLD) {
                    style |= font::BOLD;
                }
                if cell.flags.contains(Flags::ITALIC) {
                    style |= font::ITALIC;
                }
                ctx.glyph(L_TERM, cell.c, style, x, y, fg);
                if let Some(zw) = cell.zerowidth() {
                    for &z in zw.iter().take(MAX_ZEROWIDTH) {
                        ctx.glyph(L_TERM, z, style, x, y, fg);
                    }
                }
            }
        }
    }
    ctx.frame.set_clip(prev);
}

/// Vertical `theme.bg` gradient at the top of the pane indicating scrolled history above without
/// abruptly clipping the first visible row.
fn draw_top_scroll_fade(ctx: &mut Ctx, rect: Rect, y0: f32, fade_h: f32) {
    let y0 = y0.round();
    let y1 = (y0 + fade_h).round().min(rect.y + rect.h);
    let total = (y1 - y0).max(0.0);
    if total <= 0.0 {
        return;
    }
    let bg = ctx.theme.bg;
    let steps = (total / (2.0 * ctx.scale).max(1.0)).ceil().clamp(1.0, 24.0) as usize;
    let mut prev = y0;
    for k in 0..steps {
        let next = (y0 + total * (k + 1) as f32 / steps as f32).round();
        let h = next - prev;
        if h > 0.0 {
            let t = k as f32 / steps as f32;
            let a = (1.0 - t).powi(2);
            ctx.frame.rect(L_DECOR, rect.x, prev, rect.w, h, bg.alpha(a));
        }
        prev = next;
    }
}

/// Vertical start and end of a chip relative to its row, in cell heights: starts slightly below
/// the top edge and extends into the blank row the prompt leaves underneath. Together with
/// `CHIP_SEP` (in the blank row above), the gaps previous-output → rule and rule → chip are
/// equal (~0.85 rows) while chip → command is tighter (~0.6) so chips visually group with
/// their command.
pub(crate) const CHIP_TOP: f32 = 0.42;
pub(crate) const CHIP_DROP: f32 = 0.54;
/// How far down the block separator sits inside the blank row left above chips by our prompt.
pub(crate) const CHIP_SEP: f32 = 0.55;
/// Leftward shift of the chip row, in cell widths: each chip starts with a space (and ends with
/// another separating it from the next), so this aligns the first icon with the cursor column.
pub(crate) const CHIP_INSET: f32 = 1.0;

/// A chip span on a visible row (columns `start..=end`).
struct ChipRun {
    row: usize,
    start: usize,
    end: usize,
    /// Its hyperlink mark: identifies the chip kind (see `chip_kind`) and hover target.
    link: Hyperlink,
    /// Icon and its color (taken from the cells reserved for it after the leading space).
    icon: Option<(Icon, Color)>,
    /// Logos for a `tech-…` chip, one per slot (`None` for a tech unknown to this version).
    techs: Vec<Option<crate::techs::Tech>>,
    /// Diff chip counts, drawn in the small font instead of in their grid cells.
    diff: Vec<(String, Color)>,
    /// Split across two rows (see `chip_split`): skipped completely (no pill or text).
    split: bool,
    /// Visual bounds (see `chip_spans`); populated by `draw_pane`.
    span: ChipSpan,
}

/// A chip on a row: columns `start..=end`, its hyperlink mark, and whether it is split (see `chip_split`).
struct LineChip {
    start: usize,
    end: usize,
    link: Hyperlink,
    split: bool,
}

/// Visible bounds of a chip (its icon and text, or its logos), in pixels: `x` relative to grid
/// column 0 with `CHIP_INSET` already applied; `w`, its width; and `shift`, its leftward offset
/// relative to its grid cells.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ChipSpan {
    x: f32,
    w: f32,
    shift: f32,
}

/// Font for diff chip counts: the small terminal font.
const DIFF_FONT: u8 = font::SMALL;

/// Chip kind (`dir`, `git`, `diff`, `tech-…`) parsed from its hyperlink mark.
fn chip_kind(link: &Hyperlink) -> &str {
    crate::scanner::parse_mark(link.uri()).and_then(|(_, k)| k).unwrap_or("")
}

/// Draws the part of each image that the cells of `line` show (see `images`). `at`: where the row
/// starts.
fn draw_image_row<T>(ctx: &mut Ctx, images: &ImageStore, term: &Term<T>, line: Line, at: (f32, f32)) {
    let cols = term.columns();
    let grid = term.grid();
    let cells = &grid[line];
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    // In a pane narrower than when it arrived, the end of each row wraps onto the next: not drawn.
    let wrapped =
        line > term.topmost_line() && grid[Line(line.0 - 1)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut c = 0;
    while c < cols {
        let start = c;
        let image = crate::images::cell_of(&cells[Column(c)]);
        c += 1;
        let Some((uid, row, from)) = image else { continue };
        while c < cols && crate::images::cell_of(&cells[Column(c)]) == image {
            c += 1;
        }
        if start < from || (wrapped && start == 0) {
            continue;
        }
        let Some(img) = images.get(uid) else { continue };
        let (x0, x1) = ((start - from) as f32, ((c - from) as f32).min(img.cols));
        let (y0, y1) = (row as f32, (row as f32 + 1.0).min(img.rows));
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let Some(mut entry) = ctx.renderer.inline_image(uid, &img.pixels) else { continue };
        let [u0, v0, u1, v1] = entry.uv;
        let (du, dv) = ((u1 - u0) / img.cols, (v1 - v0) / img.rows);
        entry.uv = [u0 + x0 * du, v0 + y0 * dv, u0 + x1 * du, v0 + y1 * dv];
        let x = at.0 + start as f32 * cw;
        ctx.frame.glyph_stretched(L_TERM, &entry, x, at.1, (x1 - x0) * cw, (y1 - y0) * ch);
    }
}

/// Chips on row `line`, in left-to-right order.
fn line_chips<T>(term: &Term<T>, line: Line) -> Vec<LineChip> {
    let cols = term.columns();
    let row = &term.grid()[line];
    let mut out = Vec::new();
    let mut c = 0;
    while c < cols {
        let Some(link) = chip_of(&row[Column(c)]) else {
            c += 1;
            continue;
        };
        let start = c;
        while c + 1 < cols && row[Column(c + 1)].hyperlink().as_ref() == Some(&link) {
            c += 1;
        }
        let split = chip_split(term, line, start, c, &link);
        out.push(LineChip { start, end: c, link, split });
        c += 1;
    }
    out
}

/// Diff chip counts ("±3", "+10", "-2"), each paired with its cell foreground color. Hyphens
/// are replaced with a true minus sign so width and alignment match the plus sign.
fn diff_parts(row: &Row<Cell>, start: usize, end: usize) -> Vec<(String, AnsiColor)> {
    let mut out: Vec<(String, AnsiColor)> = Vec::new();
    let mut gap = true;
    for c in start + 1..=end {
        let cell = &row[Column(c)];
        if cell.c == ' ' || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            gap = true;
            continue;
        }
        let ch = if cell.c == '-' { '\u{2212}' } else { cell.c };
        match out.last_mut() {
            Some((s, _)) if !gap => s.push(ch),
            _ => out.push((ch.to_string(), cell.fg)),
        }
        gap = false;
    }
    out
}

/// Gap between two counts in the diff chip.
fn diff_gap(fonts: &Fonts) -> f32 {
    (fonts.cell(DIFF_FONT).w * 0.7).round()
}

fn diff_width<C>(fonts: &Fonts, parts: &[(String, C)]) -> f32 {
    let text: f32 = parts.iter().flat_map(|(s, _)| s.chars()).map(|c| fonts.advance(c, DIFF_FONT)).sum();
    text + diff_gap(fonts) * parts.len().saturating_sub(1) as f32
}

/// Visual span of each chip on a row (`chips`: columns, split flag, and kind, in order). Each
/// spans from its icon slot to its last non-space character (logos have no text, so up to their
/// last slot). Diff counts use the small font; the leftover width from their cells is reclaimed
/// by shifting subsequent chips left.
fn chip_spans<'a>(
    row: &Row<Cell>,
    chips: impl Iterator<Item = (usize, usize, bool, &'a str)>,
    fonts: &Fonts,
) -> Vec<ChipSpan> {
    let cw = fonts.cell_w;
    let inset = (cw * CHIP_INSET).round();
    let mut shift = 0.0;
    chips
        .map(|(start, end, split, kind)| {
            let last = (start + 1..=end).rev().find(|&c| row[Column(c)].c != ' ').unwrap_or(end.saturating_sub(1));
            let cells = last.saturating_sub(start) as f32 * cw;
            let x = (start + 1) as f32 * cw - inset - shift;
            let span = ChipSpan { x, w: cells, shift };
            if kind != "diff" {
                return span;
            }
            let w = diff_width(fonts, &diff_parts(row, start, end));
            if !split {
                shift += (cells - w).max(0.0).round();
            }
            ChipSpan { w, ..span }
        })
        .collect()
}

/// Hover background of a clickable chip (branch or diff): wraps its icon and text (`x` and `w`
/// in screen pixels) on its row starting at `row_y`. Also serves as its hit-test rectangle.
fn chip_hover_rect(x: f32, w: f32, row_y: f32, cw: f32, ch: f32) -> Rect {
    let mid = row_y + ((ch * CHIP_TOP).round() + ch + (ch * CHIP_DROP).round()) / 2.0;
    let (pad, h) = ((cw * 0.6).round(), (ch * 1.3).round());
    Rect::new((x - pad).round(), (mid - h / 2.0).round(), (w + 2.0 * pad).round(), h)
}

/// A clickable prompt chip.
pub(crate) struct ClickableChip {
    /// True for the branch chip, false for the diff chip.
    pub branch: bool,
    pub link: Hyperlink,
    /// Its hover rectangle, in screen pixels.
    pub rect: Rect,
}

/// Clickable chip (branch or diff) under screen point (`x`, `y`). `origin` comes from
/// `grid_origin`. Hit-testing works in pixels rather than grid cells because chips don't align
/// with their cells: they extend into the blank row below, the row shifts left, and anything
/// after the diff chip shifts further (see `chip_spans`). Split chips are hidden and ignored.
pub(crate) fn clickable_chip_at<T>(
    term: &Term<T>,
    origin: (f32, f32),
    fonts: &Fonts,
    x: f32,
    y: f32,
) -> Option<ClickableChip> {
    let (ox, oy) = origin;
    let (cw, ch) = (fonts.cell_w, fonts.cell_h);
    if y < oy {
        return None;
    }
    let off = term.grid().display_offset() as i32;
    let vrow = ((y - oy) / ch).floor() as i32;
    for vr in [vrow - 1, vrow] {
        if vr < 0 || vr >= term.screen_lines() as i32 {
            continue;
        }
        let line = Line(vr - off);
        let chips = line_chips(term, line);
        let row = &term.grid()[line];
        let spans = chip_spans(row, chips.iter().map(|c| (c.start, c.end, c.split, chip_kind(&c.link))), fonts);
        for (c, span) in chips.iter().zip(spans) {
            let branch = match chip_kind(&c.link) {
                "git" => true,
                "diff" => false,
                _ => continue,
            };
            let rect = chip_hover_rect(ox + span.x, span.w, oy + vr as f32 * ch, cw, ch);
            if !c.split && rect.contains(x, y) {
                return Some(ClickableChip { branch, link: c.link.clone(), rect });
            }
        }
    }
    None
}

/// Whether the chip spanning `start..=end` on `line` is split across two rows. The prompt never
/// splits a chip (it moves it whole or omits it), but resizing the terminal reflows existing
/// lines and can break a chip across rows, making it unusable.
fn chip_split<T>(term: &Term<T>, line: Line, start: usize, end: usize, link: &Hyperlink) -> bool {
    let cols = term.columns();
    let grid = term.grid();
    let wraps = |l: Line| grid[l][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    // Continues on the next row. If a different chip starts there, this one fit flush; if no
    // chip is there (zsh already cleared the remainder when redrawing), it's an orphan fragment.
    if end + 1 == cols && wraps(line) {
        let next = Line(line.0 + 1);
        let other = next <= term.bottommost_line() && chip_of(&grid[next][Column(0)]).is_some_and(|l| l != *link);
        if !other {
            return true;
        }
    }
    // Continued from the row above.
    start == 0
        && line > term.topmost_line()
        && wraps(Line(line.0 - 1))
        && chip_of(&grid[Line(line.0 - 1)][Column(cols - 1)]).as_ref() == Some(link)
}

/// Hyperlink mark of the chip owning this cell, if any.
fn chip_of(cell: &Cell) -> Option<Hyperlink> {
    cell.extra.as_ref()?;
    let link = cell.hyperlink()?;
    matches!(crate::scanner::parse_mark(link.uri()), Some((_, Some(_)))).then_some(link)
}

/// Downward offset (in cell heights) of the separator for a block starting at `line`: with our
/// prompt, that row is the blank line above the chips and the separator runs through it.
pub(crate) fn block_sep<T>(term: &Term<T>, line: Line) -> f32 {
    let below = Line(line.0 + 1);
    let chips = below <= term.bottommost_line()
        && (0..term.columns()).any(|c| chip_of(&term.grid()[below][Column(c)]).is_some());
    if chips {
        CHIP_SEP
    } else {
        0.0
    }
}

/// Visible chips: cell runs marked with `midterm:<id>:<kind>` (see `scanner`).
fn prompt_chips<T>(
    term: &Term<T>,
    offset: i32,
    rows: usize,
    cols: usize,
    theme: &Theme,
    colors: &Colors,
) -> Vec<ChipRun> {
    let mut out = Vec::new();
    for r in 0..rows {
        let line = Line(r as i32 - offset);
        let row = &term.grid()[line];
        for LineChip { start, end, link, split } in line_chips(term, line) {
            debug_assert!(end < cols);
            let kind = chip_kind(&link);
            let icon = Icon::for_chip(kind)
                .filter(|_| start + 2 <= end)
                .map(|i| (i, resolve(row[Column(start + 1)].fg, theme, colors)));
            let techs = crate::techs::from_chip(kind);
            let diff = if kind == "diff" {
                diff_parts(row, start, end).into_iter().map(|(s, c)| (s, resolve(c, theme, colors))).collect()
            } else {
                Vec::new()
            };
            let span = ChipSpan::default();
            out.push(ChipRun { row: r, start, end, link, icon, techs, diff, split, span });
        }
    }
    out
}

/// Icon representing an agent or terminal inside a space tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceIcon {
    Agent(Agent),
    Icon(Icon),
}

pub struct TabHit {
    pub index: usize,
    /// Hit-test area: full height of the top bar.
    pub rect: Rect,
    /// Visible space pill.
    pub pill: Rect,
    /// Close button (empty when only one space exists).
    pub close: Rect,
}

pub struct TabBar {
    pub height: f32,
    pub tabs: Vec<TabHit>,
    /// Gap between tabs.
    pub gap: f32,
    /// `+` button next to spaces to open a new space.
    pub new_space: Rect,
    /// Strip available for space tabs and the add button.
    pub strip: Rect,
    /// Smart-panel buttons at top right (see `smart::draw_bar_buttons`).
    pub agents: Rect,
    pub ports: Rect,
    pub procs: Rect,
    /// Agent usage stats (`crate::stats` view), to the left of the panel buttons.
    pub stats: Rect,
    /// Mobile remote control (QR card), to the right of the panel buttons.
    pub remote: Rect,
    /// Quick action to revoke the QR without opening the pairing card.
    pub revoke: Rect,
    /// Midterm update button (shown when a newer version is available).
    pub update: Rect,
}

#[derive(Clone)]
pub struct TabInfo {
    /// Stable space identity that survives reordering or closing other spaces (`tabmotion`).
    pub key: u64,
    /// Project names open in this space (e.g. "midterm · api").
    pub label: String,
    pub active: bool,
    /// A command finished while the space was inactive: `true` if it succeeded.
    pub activity: Option<bool>,
    /// Current state of its panes: busy (animated spinner) or waiting for user input.
    pub status: Activity,
    /// Agent logos and/or terminal icon present in this space.
    pub icons: Vec<SpaceIcon>,
}

/// Milliseconds per animation step of the activity spinner.
pub const SPINNER_STEP_MS: u64 = 80;

/// Clockwise dot path around the perimeter of a 2×3 cell: (column, row).
const SPINNER_PATH: [(u8, u8); 6] = [(0, 0), (1, 0), (1, 1), (1, 2), (0, 2), (0, 1)];
/// Per-dot opacity by distance behind the head, forming a fading trail.
const SPINNER_TRAIL: [f32; 6] = [1.0, 0.72, 0.49, 0.3, 0.18, 0.12];
/// Interpolation steps for the head to advance to the next dot.
const SPINNER_STEPS_PER_DOT: u64 = 2;

/// Busy indicator: six dots of height `size` in a 2×3 grid with a fading trail circling the
/// perimeter. All steps are drawn once and cycled by Core Animation without per-frame redraws
/// (see `Frame::begin_sprite`); `step` is the current phase.
pub fn draw_spinner(ctx: &mut Ctx, layer: usize, cx: f32, cy: f32, size: f32, step: u64, color: Color) {
    let dot = (size * 0.16).round().max(2.0);
    let gap = ((size - dot) / 2.0).round();
    let x0 = (cx - (gap + dot) / 2.0).round();
    let y0 = (cy - (2.0 * gap + dot) / 2.0).round();
    let n = SPINNER_PATH.len();
    // Keeps spinning even with `animations = false`: it conveys active work rather than
    // decoration (matching macOS progress indicators under Reduce Motion).
    let steps = n as u64 * SPINNER_STEPS_PER_DOT;
    ctx.frame.begin_sprite(layer, [x0, y0, gap + dot, 2.0 * gap + dot], SPINNER_STEP_MS, (step % steps) as usize);
    for step in 0..steps {
        ctx.frame.sprite_step();
        let head = (step / SPINNER_STEPS_PER_DOT) as usize % n;
        let t = (step % SPINNER_STEPS_PER_DOT) as f32 / SPINNER_STEPS_PER_DOT as f32;
        for (i, &(col, row)) in SPINNER_PATH.iter().enumerate() {
            // Distance behind the head now and at the next step.
            let d = (head + n - i) % n;
            let a = SPINNER_TRAIL[d] + (SPINNER_TRAIL[(d + 1) % n] - SPINNER_TRAIL[d]) * t;
            let (x, y) = (x0 + col as f32 * gap, y0 + row as f32 * gap);
            ctx.frame.sprite_rounded(x, y, dot, dot, dot / 2.0, color.alpha(a));
        }
    }
}

/// Dot count for the tab ring spinner.
const RING_DOTS: usize = 8;

/// Compact busy indicator for tab badges: a ring of dots of diameter `size` with a fading trail.
/// Like `draw_spinner`, animated via Core Animation without redraws and still spins when
/// animations are disabled.
pub fn draw_ring_spinner(ctx: &mut Ctx, layer: usize, cx: f32, cy: f32, size: f32, step: u64, color: Color) {
    let dot = (size * 0.24).max(1.5);
    let radius = (size - dot) / 2.0;
    let steps = RING_DOTS as u64 * SPINNER_STEPS_PER_DOT;
    let (x0, y0) = ((cx - size / 2.0).floor(), (cy - size / 2.0).floor());
    ctx.frame.begin_sprite(
        layer,
        [x0, y0, size.ceil() + 1.0, size.ceil() + 1.0],
        SPINNER_STEP_MS,
        (step % steps) as usize,
    );
    for step in 0..steps {
        ctx.frame.sprite_step();
        let head = (step / SPINNER_STEPS_PER_DOT) as usize;
        let t = (step % SPINNER_STEPS_PER_DOT) as f32 / SPINNER_STEPS_PER_DOT as f32;
        for i in 0..RING_DOTS {
            // Distance behind the head in [0, 1], driving the trail falloff.
            let d = ((head + RING_DOTS - i) % RING_DOTS) as f32 + t;
            let a = 0.14 + 0.86 * (1.0 - d / RING_DOTS as f32).powf(1.5);
            let angle = std::f32::consts::TAU * i as f32 / RING_DOTS as f32 - std::f32::consts::FRAC_PI_2;
            let (x, y) = (cx + radius * angle.cos() - dot / 2.0, cy + radius * angle.sin() - dot / 2.0);
            ctx.frame.sprite_rounded(x, y, dot, dot, dot / 2.0, color.alpha(a));
        }
    }
}

/// Scrolling marquee for a header title that does not fit: on hover it scrolls to the end,
/// pauses, and returns (repeating while hovered); on mouse leave it glides back to the start.
#[derive(Clone, Copy, Debug)]
pub struct Marquee {
    /// Target pane or tab id.
    pub id: usize,
    pub hovered: bool,
    /// When the current leg started (on hover enter/leave) and from what offset.
    pub since: std::time::Instant,
    pub from: f32,
    /// Scroll offset drawn on the last frame, in pixels.
    pub shift: f32,
}

/// Updates active marquees for whichever header is currently hovered: unhovered ones return to
/// the start and the newly hovered one begins (or resumes from its current offset).
pub fn track_marquees(ms: &mut Vec<Marquee>, hovered: Option<usize>, now: std::time::Instant) {
    for m in ms.iter_mut() {
        if m.hovered && Some(m.id) != hovered {
            *m = Marquee { hovered: false, since: now, from: m.shift, ..*m };
        }
    }
    if let Some(id) = hovered {
        match ms.iter_mut().find(|m| m.id == id) {
            Some(m) if !m.hovered => *m = Marquee { hovered: true, since: now, from: m.shift, ..*m },
            Some(_) => {},
            None => ms.push(Marquee::new(id, now)),
        }
    }
}

/// Pause before scrolling starts, in seconds.
const MARQUEE_DELAY: f32 = 0.35;
/// Hold durations at the end and back at the start.
const MARQUEE_HOLD_END: f32 = 1.2;
const MARQUEE_HOLD_START: f32 = 0.9;
/// Scroll speed in points per second.
const MARQUEE_SPEED: f32 = 40.0;

impl Marquee {
    pub fn new(id: usize, now: std::time::Instant) -> Marquee {
        Marquee { id, hovered: true, since: now, from: 0.0, shift: 0.0 }
    }

    /// Scroll offset for `over` overflowing pixels and delay until the next update, in seconds
    /// (0: next frame; `None`: settled).
    pub fn at(&self, over: f32, scale: f32, now: std::time::Instant) -> (f32, Option<f32>) {
        // Do not scroll when animations are disabled; leave the title clipped.
        if crate::anim::off() {
            return (0.0, None);
        }
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let t = now.saturating_duration_since(self.since).as_secs_f32();
        let speed = MARQUEE_SPEED * scale;
        let from = self.from.min(over);
        if !self.hovered {
            // Glide quickly back to the start with ease-out.
            let dur = (from / (3.0 * speed)).clamp(0.15, 0.35);
            if from <= 0.0 || t >= dur {
                return (0.0, None);
            }
            let k = 1.0 - (1.0 - t / dur).powi(3);
            return (from * (1.0 - k), Some(0.0));
        }
        if over <= 0.0 {
            return (0.0, None);
        }
        let leg = |d: f32| (d / speed).max(0.25);
        // If already scrolled (re-hovered while returning), continue immediately without delay.
        let delay = if from > 0.5 { 0.0 } else { MARQUEE_DELAY };
        if t < delay {
            return (from, Some(delay - t));
        }
        let t = t - delay;
        let first = leg(over - from);
        if t < first {
            return (from + (over - from) * smooth(t / first), Some(0.0));
        }
        let back = leg(over);
        let mut t = (t - first) % (MARQUEE_HOLD_END + back + MARQUEE_HOLD_START + back);
        if t < MARQUEE_HOLD_END {
            return (over, Some(MARQUEE_HOLD_END - t));
        }
        t -= MARQUEE_HOLD_END;
        if t < back {
            return (over * (1.0 - smooth(t / back)), Some(0.0));
        }
        t -= back;
        if t < MARQUEE_HOLD_START {
            return (0.0, Some(MARQUEE_HOLD_START - t));
        }
        (over * smooth((t - MARQUEE_HOLD_START) / back), Some(0.0))
    }
}

/// Height of the top window bar (and width of a folded pane), in pixels.
pub fn bar_height(fonts: &Fonts, scale: f32) -> f32 {
    (fonts.cell_h + 22.0 * scale).max(38.0 * scale).round()
}

/// Maximum number of icons (agent logos and/or terminal) shown in a space tab.
const MAX_SPACE_ICONS: usize = 4;

/// Top bar with Space tabs on the left (after window controls or the sidebar) and quick actions
/// for usage stats, processes, ports, and remote control on the right.
#[allow(clippy::too_many_arguments)]
pub fn tab_bar_layout(
    fonts: &Fonts,
    scale: f32,
    width: f32,
    inset: f32,
    tabs: &[TabInfo],
    show_tools: bool,
    remote_on: bool,
    update_label: Option<&str>,
) -> TabBar {
    let height = bar_height(fonts, scale);
    let margin = (4.0 * scale).round();
    let pill_h = height - 2.0 * margin;
    let gap = (4.0 * scale).round();
    let right = (8.0 * scale).round();
    let agents = Rect::default();
    let update_width = |label: &str| {
        let style = font::UI | font::SMALL | font::BOLD;
        let text_w: f32 = label.chars().map(|c| fonts.advance(c, style)).sum::<f32>().ceil();
        let icon_px = (pill_h * 0.48).round();
        let pad_x = (9.0 * scale).round();
        let icon_gap = (5.0 * scale).round();
        (2.0 * pad_x + icon_px + icon_gap + text_w).ceil()
    };
    if !show_tools {
        let update = update_label
            .map(update_width)
            .filter(|&uw| width - right - uw >= inset)
            .map_or(Rect::default(), |uw| Rect::new(width - right - uw, margin, uw, pill_h));
        return TabBar {
            height,
            tabs: Vec::new(),
            gap,
            new_space: Rect::default(),
            strip: Rect::default(),
            agents,
            ports: Rect::default(),
            procs: Rect::default(),
            stats: Rect::default(),
            remote: Rect::default(),
            revoke: Rect::default(),
            update,
        };
    }
    // Keep the revoke button fixed as mobile clients connect/disconnect; it never occupies the
    // spot of the icon that would trigger a new QR on a double click.
    let mut remote = Rect::new(width - right - pill_h, margin, pill_h, pill_h);
    let mut revoke = Rect::default();
    let mut edge = remote.x;
    if remote_on {
        use crate::i18n::{t, S};
        let measure = |text: &str| {
            text.chars().map(|c| fonts.advance(c, font::UI | font::SMALL | font::BOLD)).sum::<f32>().ceil()
        };
        let full = measure(t(S::RemoteOff)) + (20.0 * scale).round();
        let short = measure(t(S::RemoteOffShort)) + (14.0 * scale).round();
        let label = measure(t(S::RemoteIdle)).max(measure(t(S::RemoteMany))) + (10.0 * scale).round();
        let room = remote.x - inset - 4.0 * (pill_h + gap) - gap;
        if room >= full + label {
            remote.x -= label;
            remote.w += label;
        }
        let rw = if room >= full { full } else { short };
        revoke = Rect::new(remote.x - gap - rw, margin, rw, pill_h);
        edge = revoke.x;
    }
    // On very narrow windows, prioritize keeping remote access visible.
    let mut tool = || {
        if remote_on && edge - (pill_h + gap) < inset {
            return Rect::default();
        }
        edge -= gap + pill_h;
        Rect::new(edge, margin, pill_h, pill_h)
    };
    let ports = tool();
    let procs = tool();
    let stats = tool();
    let update =
        update_label.map(update_width).filter(|&uw| edge - (uw + gap) >= inset).map_or(Rect::default(), |uw| {
            edge -= gap + uw;
            Rect::new(edge, margin, uw, pill_h)
        });

    let strip_right = (edge - 2.0 * gap).max(inset);
    let strip = Rect::new(inset, margin, strip_right - inset, pill_h);
    let avail = (strip.w - pill_h - gap).max(0.0);
    let closable = tabs.len() > 1;
    // System UI font height varies across platforms. Clamping the button size
    // keeps tab close buttons visible when the "Update" pill appears.
    let cs = (pill_h - 8.0 * scale).clamp(12.0 * scale, 22.0 * scale).round();
    let close_room = if closable { cs + (4.0 * scale).round() } else { 0.0 };
    let pad = (9.0 * scale).round();
    let logo_px = (14.0 * scale).round();
    let icon_gap = (3.0 * scale).round();
    let min_w = (logo_px + 2.0 * pad + 36.0 * scale).round();
    let max_w = (240.0 * scale).round();

    let natural: Vec<f32> = tabs
        .iter()
        .map(|t| {
            let n = t.icons.len().min(MAX_SPACE_ICONS);
            let icons_w =
                if n == 0 { 0.0 } else { n as f32 * logo_px + (n - 1) as f32 * icon_gap + (7.0 * scale).round() };
            let text_w: f32 = t.label.chars().map(|c| fonts.advance(c, TAB_FONT)).sum();
            (2.0 * pad + icons_w + text_w + close_room).ceil().clamp(min_w, max_w)
        })
        .collect();

    let total_gaps = gap * tabs.len().saturating_sub(1) as f32;
    let sum_nat: f32 = natural.iter().sum();
    let widths: Vec<f32> = if tabs.is_empty() || sum_nat + total_gaps <= avail {
        natural
    } else {
        let budget = (avail - total_gaps).max(0.0);
        // Reserve a minimum width for every tab before distributing the rest so a short
        // label next to several long ones does not crowd out the rest of the bar.
        let count = tabs.len() as f32;
        let base = (cs + 2.0 * pad).min((budget / count).floor());
        let ratio = (budget - count * base) / (sum_nat - count * base);
        natural.into_iter().map(|w| base + ((w - base) * ratio).floor()).collect()
    };

    let mut x = inset;
    let mut hits = Vec::with_capacity(tabs.len());
    for (i, &tw) in widths.iter().enumerate() {
        if tw < 1.0 {
            break;
        }
        let pill = Rect::new(x, margin, tw, pill_h);
        let rect = Rect::new(x, 0.0, tw, height);
        let cs = cs.min(tw - 2.0 * pad);
        let close = if closable && cs >= (14.0 * scale).round() {
            Rect::new(x + tw - cs - (5.0 * scale).round(), (margin + (pill_h - cs) / 2.0).round(), cs, cs)
        } else {
            Rect::default()
        };
        hits.push(TabHit { index: i, rect, pill, close });
        x += tw + gap;
    }
    let new_space =
        if x + pill_h <= strip_right + 1.0 { Rect::new(x, margin, pill_h, pill_h) } else { Rect::default() };
    TabBar { height, tabs: hits, gap, new_space, strip, agents, ports, procs, stats, remote, revoke, update }
}

/// Font for space titles, card headers, and folded strips: the system UI font.
pub const TAB_FONT: u8 = font::UI;

/// Draws the space tab bar with motion (`TabMotion`): tabs at their current frame positions,
/// sliding active highlight, and the `+` new-space button. `still`: disable animations.
#[allow(clippy::too_many_arguments)]
pub fn draw_tab_bar(
    ctx: &mut Ctx,
    bar: &TabBar,
    tabs: &[TabInfo],
    hover: Option<(f32, f32)>,
    spin: u64,
    marquees: &mut Vec<Marquee>,
    motion: &mut crate::tabmotion::TabMotion,
    still: bool,
    now: std::time::Instant,
) -> Option<f32> {
    if bar.strip.w <= 0.0 {
        return None;
    }
    let theme = ctx.theme;
    let s = ctx.scale;
    let radius = (6.0 * s).round();
    let inside = |r: &Rect| r.w > 0.0 && hover.is_some_and(|(x, y)| r.contains(x, y));
    let hovered = bar.tabs.iter().find(|h| inside(&h.rect)).map(|h| h.index);
    track_marquees(marquees, hovered, now);
    let shown = motion.update(bar, tabs, hovered, still, now);

    // Draw tab backgrounds first, then the sliding active highlight over them, and finally
    // each tab's foreground contents.
    let tab_radius = |p: &Rect| (7.0 * s).round().min(p.w / 2.0).min(p.h / 2.0);
    let tint = |k: f32| theme.chrome.mix(theme.fg, k);
    let rest = |hover: f32| tint(0.025).mix(tint(if theme.dark { 0.06 } else { 0.055 }), hover);
    if let Some(hole) = shown.placeholder {
        ctx.rounded(L_UI, hole, tab_radius(&hole), theme.accent.alpha(0.13));
    }
    for st in &shown.tabs {
        if !(shown.lifted && st.info.active) {
            ctx.rounded(L_UI, st.pill, tab_radius(&st.pill), rest(st.hover).alpha(st.alpha));
        }
    }
    let line = s.round().max(1.0);
    let active_fill = tint(if theme.dark { 0.085 } else { 0.075 });
    let front = if shown.lifted { L_TOP } else { L_UI };
    if let Some(p) = shown.highlight.filter(|p| p.w >= 1.0) {
        let r = tab_radius(&p);
        let edge = if shown.placeholder.is_some() { theme.accent } else { theme.selected_border() };
        ctx.rounded(front, p, r, edge);
        let inner = Rect::new(p.x + line, p.y + line, (p.w - 2.0 * line).max(0.0), (p.h - 2.0 * line).max(0.0));
        ctx.rounded(front, inner, (r - line).max(0.0), active_fill);
    }
    let mut wake: Option<f32> = None;
    for st in &shown.tabs {
        let marquee = st.index.and_then(|i| marquees.iter_mut().find(|m| m.id == i));
        let hit = st.index.and_then(|i| bar.tabs.iter().find(|h| h.index == i));
        // Anchor the close button to this frame's pill (`hit.close` holds the resting position).
        let close = hit.filter(|h| h.close.w > 0.0).map_or(Rect::default(), |h| {
            Rect::new(st.pill.x + st.pill.w - h.close.w - (5.0 * s).round(), h.close.y, h.close.w, h.close.h)
        });
        let bg = rest(st.hover).mix(active_fill, st.active);
        let cover = shown.highlight.filter(|_| shown.lifted && !st.info.active);
        let layer = if st.info.active { front } else { L_UI };
        if let Some(n) = draw_space_tab(ctx, st, layer, cover, close, bg, hover, spin, marquee, now) {
            wake = Some(wake.map_or(n, |w| w.min(n)));
        }
    }
    marquees.retain(|m| m.id < tabs.len() && (m.hovered || m.shift > 0.0));

    // Hit-test against the resting rect (`bar.new_space`), but draw at this frame's animated rect.
    let r = shown.new_space;
    if r.w > 0.0 {
        let over = inside(&bar.new_space);
        if over {
            ctx.rounded(L_UI, r, radius, theme.chrome.mix(theme.fg, 0.1));
        }
        let px = (14.0 * s).round();
        if let Some(g) = ctx.renderer.icon(Icon::Plus, px as u32) {
            let x = (r.x + (r.w - px) / 2.0).round();
            let y = (r.y + (r.h - px) / 2.0).round();
            ctx.frame.glyph(L_UI, &g, x, y, if over { theme.fg } else { theme.muted });
        }
    }
    wake
}

/// Draws a Space tab: agent logos and/or terminal icon, activity badge, project names, and
/// hover close button (background and active highlight are drawn by `draw_tab_bar`). `bg` is
/// the fill underneath for cutting out stacked logos. Everything clips to the pill, which may
/// be animating in width.
#[allow(clippy::too_many_arguments)]
fn draw_space_tab(
    ctx: &mut Ctx,
    st: &crate::tabmotion::ShownTab,
    layer: usize,
    cover: Option<Rect>,
    close: Rect,
    bg: Color,
    hover: Option<(f32, f32)>,
    spin: u64,
    marquee: Option<&mut Marquee>,
    now: std::time::Instant,
) -> Option<f32> {
    let theme = ctx.theme;
    let s = ctx.scale;
    let t = &st.info;
    let lc = ctx.fonts.cell(TAB_FONT);
    let p = st.pill;
    let inside = |r: &Rect| r.w > 0.0 && hover.is_some_and(|(x, y)| r.contains(x, y));
    let clip_before = ctx.frame.intersect_clip([p.x, p.y, p.w, p.h]);
    let mark = ctx.frame.mark();
    // Fully lit when active or hovered.
    let lit = st.active.max(st.hover);

    let pad = (9.0 * s).round();
    let logo_px = (14.0 * s).round();
    let icon_gap = (3.0 * s).round();
    // Close button fades in with hover, and the title yields space smoothly alongside it.
    let close_k = if close.w > 0.0 { st.hover } else { 0.0 };
    let full_right = p.x + p.w - pad;
    let right_limit = full_right + (close.x - (3.0 * s).round() - full_right) * close_k;
    let avail_inner = (right_limit - (p.x + pad)).max(0.0);

    // Icons: side by side when there is room for project names; on narrow tabs, stack them with
    // a cutout rim so every agent and terminal remains recognizable.
    let max_icons = t.icons.len().min(MAX_SPACE_ICONS);
    let loose_step = logo_px + icon_gap;
    let tight_step = (logo_px * 0.7).round().max(1.0);
    let cluster_w = |n: usize, step: f32| if n == 0 { 0.0 } else { logo_px + (n - 1) as f32 * step };
    let text_min = (3.5 * lc.w).min(avail_inner * 0.45);
    let (shown, step, stacked) = if max_icons == 0 || avail_inner < logo_px {
        (0, loose_step, false)
    } else if cluster_w(max_icons, loose_step) + (7.0 * s).round() + text_min <= avail_inner {
        (max_icons, loose_step, false)
    } else {
        let n = (1..=max_icons)
            .rev()
            .find(|&n| cluster_w(n, tight_step) + (6.0 * s).round() + text_min <= avail_inner)
            .unwrap_or(1);
        (n, tight_step, n > 1)
    };
    let icons_w = cluster_w(shown, step);

    let ring = (8.0 * s).round();
    let dot = (6.0 * s).round();
    let mark_badge = match t.status {
        Activity::Busy => Some((ring, None)),
        Activity::Waiting => Some((dot, Some(theme.ansi[3]))),
        Activity::Idle => t.activity.map(|ok| (dot, Some(if ok { theme.success } else { theme.error }))),
    };

    let logo_x = p.x + pad;
    let extra = match (shown, mark_badge) {
        (0, None) => 0.0,
        (0, Some((size, _))) => size + (6.0 * s).round(),
        _ => icons_w + (7.0 * s).round(),
    };
    let tx = logo_x + extra;
    let ty = (p.y + (p.h - lc.h) / 2.0).round();
    let color = theme.muted.mix(theme.fg.mix(theme.muted, 0.25), st.hover).mix(theme.fg, st.active);
    let mut wake = None;
    if right_limit > tx {
        let mut shift = 0.0;
        if let Some(m) = marquee {
            let (sh, next) = m.at(ctx.text_overflow(tx, right_limit, &t.label, TAB_FONT), s, now);
            m.shift = sh;
            shift = sh;
            wake = next;
        }
        ctx.text_slide(layer, tx, right_limit, ty, &t.label, color, TAB_FONT, shift);
    }

    let alpha = 0.8 + 0.2 * lit;
    let iy = (p.y + (p.h - logo_px) / 2.0).round();
    let draw_one = |ctx: &mut Ctx, icon: SpaceIcon, x: f32| match icon {
        SpaceIcon::Agent(agent) => draw_logo(ctx, layer, agent, x, iy, logo_px, color, alpha),
        SpaceIcon::Icon(ic) => {
            if let Some(g) = ctx.renderer.icon(ic, logo_px as u32) {
                ctx.frame.glyph(layer, &g, x, iy, color);
            }
        },
    };
    if stacked {
        for (i, &ic) in t.icons.iter().take(shown).enumerate().rev() {
            let x = (logo_x + i as f32 * step).round();
            if i + 1 < shown {
                let cut_pad = (1.5 * s).round().max(1.0);
                let cut = Rect::new(x - cut_pad, iy - cut_pad, logo_px + 2.0 * cut_pad, logo_px + 2.0 * cut_pad);
                ctx.rounded(layer, cut, cut.w / 2.0, bg);
            }
            draw_one(ctx, ic, x);
        }
    } else {
        for (i, &ic) in t.icons.iter().take(shown).enumerate() {
            let x = (logo_x + i as f32 * step).round();
            draw_one(ctx, ic, x);
        }
    }

    if let Some((size, c)) = mark_badge.filter(|(size, _)| avail_inner >= *size) {
        let (mx, my) = if shown > 0 {
            (logo_x + icons_w - s.round(), iy + s.round())
        } else {
            (logo_x + size / 2.0, p.y + p.h / 2.0)
        };
        // The animated spinner has its own layer; avoid letting it peek through a dragged tab.
        if !cover.is_some_and(|p| mx + size > p.x && mx - size < p.x + p.w) {
            let badge = if layer == L_TOP { crate::renderer::L_TOP_BADGE } else { L_TOP };
            draw_badge(ctx, badge, mx.round(), my.round(), size, c, (shown > 0).then_some(bg), lit > 0.5, spin);
        }
    }

    if close_k > 0.0 {
        let close_mark = ctx.frame.mark();
        let over = inside(&close);
        if over {
            ctx.rounded(layer, close, (4.0 * s).round(), theme.fg.alpha(0.12));
        }
        let ipx = (close.h * 0.58).round();
        if let Some(g) = ctx.renderer.icon(Icon::Close, ipx as u32) {
            let cx = (close.x + (close.w - ipx) / 2.0).round();
            let cy = (close.y + (close.h - ipx) / 2.0).round();
            ctx.frame.glyph(layer, &g, cx, cy, if over { theme.fg } else { theme.muted });
        }
        if close_k < 1.0 {
            ctx.frame.fade_since(close_mark, close_k);
        }
    }
    if st.alpha < 1.0 {
        ctx.frame.fade_since(mark, st.alpha);
    }
    ctx.frame.set_clip(clip_before);
    wake
}

/// Width of a folded pane: matches the tab bar height.
pub fn fold_width(fonts: &Fonts, scale: f32) -> f32 {
    bar_height(fonts, scale)
}

pub struct Folded<'a> {
    pub rect: Rect,
    /// Running command (or folder), matching a tab title.
    pub label: &'a str,
    /// Agent running inside: its logo sits at the top. Without an agent, `icon` (terminal or
    /// smart-panel icon) is used.
    pub agent: Option<Agent>,
    pub icon: Icon,
    pub status: Activity,
    /// A command finished while folded: `true` if it succeeded.
    pub done: Option<bool>,
    pub hovered: bool,
    /// In floating mode, the strip renders as a bordered vertical rounded pill.
    pub floating: bool,
}

/// Folded pane: a vertical tab styled like the top bar tabs turned sideways. At the top, the
/// agent logo (or icon) with its status badge; below, the title in the system font read
/// top-to-bottom.
pub fn draw_folded(ctx: &mut Ctx, f: &Folded, spin: u64) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let tint = |t: f32| theme.chrome.mix(theme.fg, t);
    let r = f.rect;
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    // Slightly recessed bar fill; matches hovered tab fill on hover.
    let bg = if f.hovered { tint(0.08) } else { tint(0.04) };
    if f.floating {
        let radius = (9.0 * s).round();
        let line = s.round().max(1.0);
        let edge = if f.hovered { theme.fg.mix(theme.border, 0.7) } else { theme.border };
        ctx.rounded(L_TERM, r, radius, edge);
        let inner = Rect::new(r.x + line, r.y + line, (r.w - 2.0 * line).max(1.0), (r.h - 2.0 * line).max(1.0));
        ctx.rounded(L_TERM, inner, (radius - line).max(0.0), bg);
    } else {
        ctx.rect(L_TERM, r, bg);
    }
    let color = if f.hovered { theme.fg.mix(theme.muted, 0.35) } else { theme.muted };

    // Logo centered in the top square across the strip. While a card shrinks into a strip, pin
    // it to its destination corner at top-left.
    let side = r.w.min(fold_width(ctx.fonts, s));
    let logo_px = (14.0 * s).round();
    let x = (r.x + (side - logo_px) / 2.0).round();
    let y = (r.y + (side - logo_px) / 2.0).round();
    match f.agent {
        Some(agent) => draw_logo(ctx, L_DECOR, agent, x, y, logo_px, color, if f.hovered { 1.0 } else { 0.8 }),
        None => {
            if let Some(g) = ctx.renderer.icon(f.icon, logo_px as u32) {
                ctx.frame.glyph(L_DECOR, &g, x, y, color);
            }
        },
    }
    let ring = (8.0 * s).round();
    let d = (6.0 * s).round();
    let mark = match f.status {
        Activity::Busy => Some((ring, None)),
        Activity::Waiting => Some((d, Some(theme.ansi[3]))),
        Activity::Idle => f.done.map(|ok| (d, Some(if ok { theme.success } else { theme.error }))),
    };
    if let Some((size, c)) = mark {
        // Above the glyph layer so the logo does not occlude the badge.
        let (mx, my) = ((x + logo_px - s.round()).round(), (y + s.round()).round());
        draw_badge(ctx, L_PANE_UI, mx, my, size, c, Some(bg), f.hovered, spin);
    }

    let lc = ctx.fonts.cell(TAB_FONT);
    let top = y + logo_px + (6.0 * s).round();
    let room = r.y + r.h - top - (8.0 * s).round();
    if room >= lc.w {
        let label = ctx.fit(f.label, room, TAB_FONT);
        ctx.text_down(L_DECOR, (r.x + (side - lc.h) / 2.0).round(), top, &label, color, TAB_FONT);
    }
}

/// Draws `agent`'s logo of size `px` at (`x`, `y`): monochrome ink uses `color`; full-color
/// layers use opacity `alpha` (slightly dimmed on background tabs, matching the title).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_logo(ctx: &mut Ctx, layer: usize, agent: Agent, x: f32, y: f32, px: f32, color: Color, alpha: f32) {
    let (ink, own) = ctx.renderer.logo(agent, px as u32);
    if let Some(g) = ink {
        ctx.frame.glyph(layer, &g, x, y, color);
    }
    if let Some(g) = own {
        ctx.frame.glyph(layer, &g, x, y, ctx.theme.fg.alpha(alpha));
    }
}

/// Vendor logo for a model `Family`, like `draw_logo`. Returns `false` if none exists.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_family_logo(
    ctx: &mut Ctx,
    layer: usize,
    family: crate::stats::summary::Family,
    x: f32,
    y: f32,
    px: f32,
    color: Color,
    alpha: f32,
) -> bool {
    let (ink, own) = ctx.renderer.family_logo(family, px as u32);
    if ink.is_none() && own.is_none() {
        return false;
    }
    if let Some(g) = ink {
        ctx.frame.glyph(layer, &g, x, y, color);
    }
    if let Some(g) = own {
        ctx.frame.glyph(layer, &g, x, y, ctx.theme.fg.alpha(alpha));
    }
    true
}

/// Tab status badge centered at (`mx`, `my`): spinning ring (when `c` is `None`) or colored dot
/// (`Some(c)`). Over a logo, `bg` (tab fill) punches a cutout separating the badge from it.
/// `lit`: tab is active or hovered.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_badge(
    ctx: &mut Ctx,
    layer: usize,
    mx: f32,
    my: f32,
    size: f32,
    c: Option<Color>,
    bg: Option<Color>,
    lit: bool,
    spin: u64,
) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let line = s.round().max(1.0);
    if let Some(bg) = bg {
        let cut = size + 2.0 * (1.5 * s).round().max(1.0);
        ctx.rounded(layer, Rect::new(mx - cut / 2.0, my - cut / 2.0, cut, cut), cut / 2.0, bg);
        if c.is_none() {
            // Spin the ring over a dark disc (light in light themes) with a thin rim so it stays
            // crisp over the logo.
            let disc = if theme.dark { Color::hex("#000000") } else { Color::hex("#ffffff") };
            let edge = cut + 2.0 * line;
            let rim = theme.chrome.mix(theme.fg, 0.16);
            ctx.rounded(layer, Rect::new(mx - edge / 2.0, my - edge / 2.0, edge, edge), edge / 2.0, rim);
            if let Some(disc) = disc {
                ctx.rounded(layer, Rect::new(mx - cut / 2.0, my - cut / 2.0, cut, cut), cut / 2.0, disc);
            }
        }
    }
    match c {
        None => {
            let c = if lit { theme.fg } else { theme.fg.mix(theme.muted, 0.35) };
            draw_ring_spinner(ctx, layer, mx, my, size, spin, c);
        },
        Some(c) => ctx.rounded(layer, Rect::new(mx - size / 2.0, my - size / 2.0, size, size), size / 2.0, c),
    }
}

/// Interaction state of a resizable divider grip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grip {
    Rest,
    Hover,
    Drag,
}

/// Draws a resizable divider (`line`, at its normal thickness). On hover it does not thicken:
/// it shifts softly toward the accent with a faint halo on each side; while dragging, full accent.
pub fn draw_grip(ctx: &mut Ctx, line: Rect, grip: Grip) {
    let (border, accent) = (ctx.theme.border, ctx.theme.accent);
    let (core, halo) = match grip {
        Grip::Rest => return ctx.rect(L_UI, line, border),
        Grip::Hover => (border.mix(accent, 0.6), accent.alpha(0.08)),
        Grip::Drag => (accent, accent.alpha(0.16)),
    };
    let e = ctx.scale.round().max(1.0);
    let (a, b) = if line.h >= line.w {
        (Rect::new(line.x - e, line.y, e, line.h), Rect::new(line.x + line.w, line.y, e, line.h))
    } else {
        (Rect::new(line.x, line.y - e, line.w, e), Rect::new(line.x, line.y + line.h, line.w, e))
    };
    ctx.rect(L_UI, a, halo);
    ctx.rect(L_UI, b, halo);
    ctx.rect(L_UI, line, core);
}

pub struct SearchLayout {
    pub rect: Rect,
    pub buttons: [(SearchButton, Rect); 6],
}

impl SearchLayout {
    pub fn button_at(&self, x: f32, y: f32) -> Option<SearchButton> {
        self.buttons.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }
}

/// Search bar floating at top-right of the pane, with `Aa`, `ab`, `.*`, ↑, ↓, and × buttons.
pub fn search_layout(fonts: &Fonts, scale: f32, pane: Rect) -> SearchLayout {
    let (cw, ch) = (fonts.cell_w, fonts.cell_h);
    let m = (8.0 * scale).round();
    let h = (ch * 1.9).round();
    let w = (cw * 54.0).min(pane.w - 2.0 * m).max(0.0).round();
    let rect = Rect::new((pane.x + pane.w - m - w).round(), (pane.y + m).round(), w, h);
    let inset = (5.0 * scale).round();
    let side = h - 2.0 * inset;
    let gap = (2.0 * scale).round();
    let close = Rect::new(rect.x + rect.w - inset - side, rect.y + inset, side, side);
    let next = Rect::new(close.x - gap - side, close.y, side, side);
    let prev = Rect::new(next.x - gap - side, close.y, side, side);
    let regex = Rect::new(prev.x - gap * 3.0 - side, close.y, side, side);
    let word = Rect::new(regex.x - gap - side, close.y, side, side);
    let case = Rect::new(word.x - gap - side, close.y, side, side);
    SearchLayout {
        rect,
        buttons: [
            (SearchButton::Case, case),
            (SearchButton::WholeWord, word),
            (SearchButton::Regex, regex),
            (SearchButton::Prev, prev),
            (SearchButton::Next, next),
            (SearchButton::Close, close),
        ],
    }
}

pub fn draw_search(ctx: &mut Ctx, lay: &SearchLayout, s: &Search) {
    let state =
        SearchBox { query: &s.query, opts: s.opts, count: s.count, index: s.index, hover: s.hover, caret: true };
    draw_search_box(ctx, lay, &state, crate::i18n::t(crate::i18n::S::SearchPlaceholder));
}

/// State displayed by the search card (terminal or file viewer).
pub struct SearchBox<'a> {
    pub query: &'a str,
    pub opts: search::SearchOptions,
    pub count: usize,
    pub index: Option<usize>,
    pub hover: Option<SearchButton>,
    /// Receives keyboard input: show the text caret.
    pub caret: bool,
}

/// Magnifying glass, query text, "3 of 12", and navigation buttons in the system font. With no
/// matches, the border, icon, and status switch to the error color.
pub fn draw_search_box(ctx: &mut Ctx, lay: &SearchLayout, s: &SearchBox, placeholder: &str) {
    use crate::i18n::{t, tf, S};
    const UI: u8 = font::UI;
    let theme = ctx.theme;
    let (cw, ch, sc) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let r = lay.rect;
    if r.w < 12.0 * cw {
        return;
    }
    let line = sc.round().max(1.0);
    let radius = (8.0 * sc).round();
    let none = !s.query.is_empty() && s.count == 0;

    // Soft shadow, border, and opaque fill, matching file preview overlays.
    let shadow = if theme.dark { 0.28 } else { 0.10 };
    for (i, a) in [(3.0, 0.25), (2.0, 0.45), (1.0, 0.7)] {
        let e = (i * 2.0 * sc).round();
        let sr = Rect::new(r.x - e, r.y - e + 2.0 * sc, r.w + 2.0 * e, r.h + 2.0 * e);
        ctx.rounded(L_UI, sr, radius + e, Color([0.0, 0.0, 0.0, shadow * a / 3.0]));
    }
    let base = if theme.dark { theme.bg.mix(theme.fg, 0.06) } else { theme.bg };
    let bg = Color([base.0[0], base.0[1], base.0[2], 1.0]);
    ctx.rounded(L_UI, r, radius, if none { theme.error.alpha(0.8) } else { theme.border });
    ctx.rounded(L_UI, Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line), radius - line, bg);

    // Buttons: Aa, ab, .* toggles plus ↑, ↓, × navigation.
    for (b, br) in lay.buttons {
        let is_toggle = matches!(b, SearchButton::Case | SearchButton::WholeWord | SearchButton::Regex);
        let active = match b {
            SearchButton::Case => s.opts.case,
            SearchButton::WholeWord => s.opts.word,
            SearchButton::Regex => s.opts.regex,
            _ => false,
        };
        let enabled = is_toggle || b == SearchButton::Close || s.count > 0;
        let hovered = enabled && s.hover == Some(b);
        if active {
            ctx.rounded(L_UI, br, (5.0 * sc).round(), theme.accent.alpha(if theme.dark { 0.24 } else { 0.16 }));
        } else if hovered {
            ctx.rounded(L_UI, br, (5.0 * sc).round(), theme.fg.alpha(if theme.dark { 0.10 } else { 0.07 }));
        }
        if is_toggle {
            let label = match b {
                SearchButton::Case => "Aa",
                SearchButton::WholeWord => "ab",
                SearchButton::Regex => ".*",
                _ => "",
            };
            let style = font::UI | font::SMALL | if active { font::BOLD } else { 0 };
            let cell = ctx.fonts.cell(style);
            let tw = ctx.text_width_in(label, style);
            let c = if active {
                theme.accent
            } else if hovered {
                theme.fg
            } else {
                theme.muted
            };
            ctx.text(L_UI, br.x + (br.w - tw) / 2.0, br.y + (br.h - cell.h) / 2.0, label, c, style);
            continue;
        }
        let icon = match b {
            SearchButton::Prev => Icon::ArrowUp,
            SearchButton::Next => Icon::ArrowDown,
            SearchButton::Close => Icon::Close,
            _ => unreachable!(),
        };
        // Matching the button's parity centers the icon on integer pixels.
        let mut px = (br.h * 0.55).round();
        if (br.h - px) % 2.0 != 0.0 {
            px += 1.0;
        }
        if let Some(g) = ctx.renderer.icon(icon, px as u32) {
            let c = if !enabled {
                theme.muted.alpha(0.35)
            } else if hovered {
                theme.fg
            } else {
                theme.muted
            };
            ctx.frame.glyph(L_UI, &g, br.x + (br.w - px) / 2.0, br.y + (br.h - px) / 2.0, c);
        }
    }
    let first = lay.buttons[0].1;
    let sep_x = (first.x - (0.6 * cw).round()).round();
    let sep_h = (r.h * 0.45).round();
    ctx.frame.rect(L_UI, sep_x, (r.y + (r.h - sep_h) / 2.0).round(), line, sep_h, theme.border);

    // Search icon.
    let ui = ctx.fonts.cell(UI);
    let ty = (r.y + (r.h - ui.h) / 2.0).round();
    let mut x = r.x + (0.9 * cw).round();
    let icon_px = (ch * 0.72).round() as u32;
    if let Some(g) = ctx.renderer.icon(Icon::Search, icon_px) {
        let c = if none {
            theme.error
        } else if s.query.is_empty() {
            theme.muted
        } else {
            theme.fg
        };
        ctx.frame.glyph(L_UI, &g, x, (r.y + (r.h - icon_px as f32) / 2.0).round(), c);
        x += icon_px as f32 + (0.6 * cw).round();
    }

    // Match position: "3 of 12", or "No results".
    let total = if s.count >= SEARCH_CAP { format!("{SEARCH_CAP}+") } else { s.count.to_string() };
    let status = match (s.query.is_empty(), s.count, s.index) {
        (true, _, _) => String::new(),
        (false, 0, _) => t(S::SearchNoResults).to_string(),
        (false, _, Some(i)) => tf(S::SearchPosition, &[&i, &total]),
        (false, _, None) => total,
    };
    let sw = ctx.text_width_in(&status, UI);
    let status_x = (sep_x - (0.8 * cw).round() - sw).round();
    if !status.is_empty() && status_x > x + 4.0 * cw {
        ctx.text(L_UI, status_x, ty, &status, if none { theme.error } else { theme.muted }, UI);
    }

    // Query text (keeping the trailing end if overflowing) and caret, or placeholder when empty.
    let room = (if status.is_empty() { sep_x } else { status_x } - cw - x).max(cw);
    let caret_w = (1.5 * sc).round().max(1.0);
    let caret_x = if s.query.is_empty() {
        let hint = ctx.fit(placeholder, room, UI);
        ctx.text(L_UI, x + caret_w + line, ty, &hint, theme.muted, UI);
        x
    } else {
        let q = ctx.fit_tail(s.query, room, UI);
        ctx.text(L_UI, x, ty, &q, theme.fg, UI) + line
    };
    if s.caret {
        let caret = Rect::new(caret_x.round(), ty + (ui.h * 0.1).round(), caret_w, (ui.h * 0.8).round());
        ctx.rect(L_UI, caret, theme.accent);
    }
}

pub struct PaletteSection {
    pub y: f32,
    pub height: f32,
    pub title: &'static str,
    pub tasks: bool,
    pub separator: bool,
}

pub struct PaletteLayout {
    pub rect: Rect,
    pub rows: Vec<Rect>,
    pub sections: Vec<PaletteSection>,
    /// Optional subtle background wrapping the project tasks section.
    pub tasks_box: Option<Rect>,
}

pub const PALETTE_ROWS: usize = 10;

pub fn palette_layout(fonts: &Fonts, scale: f32, win_w: f32, top: f32, pal: &Palette, scroll: usize) -> PaletteLayout {
    let (cw, ch) = (fonts.cell_w, fonts.cell_h);
    let w = (cw * 72.0).min(win_w - 32.0 * scale).max(cw * 20.0);
    let x = ((win_w - w) / 2.0).round();
    let row_h = (ch * 1.5).round();
    let hdr_h = (ch * 1.15).round();
    let sep_gap = (6.0 * scale).round();
    let input_h = (ch * 2.2).round();
    let n = pal.results.len().saturating_sub(scroll).min(PALETTE_ROWS);
    let has_tasks = (0..n).any(|i| pal.item(scroll + i).is_some_and(Item::is_task));

    let mut y = top + input_h + if n > 0 { 4.0 * scale } else { 0.0 };
    let mut rows = Vec::with_capacity(n);
    let mut sections = Vec::new();
    let mut tasks_start: Option<f32> = None;
    let mut tasks_end: Option<f32> = None;
    let mut prev_was_task: Option<bool> = None;

    for i in 0..n {
        let is_task = pal.item(scroll + i).is_some_and(Item::is_task);
        if has_tasks {
            match (prev_was_task, is_task) {
                (None, true) => {
                    tasks_start = Some(y);
                    sections.push(PaletteSection {
                        y,
                        height: hdr_h,
                        title: crate::i18n::t(crate::i18n::S::PaletteTasksHeader),
                        tasks: true,
                        separator: false,
                    });
                    y += hdr_h;
                },
                (Some(true), false) => {
                    tasks_end = Some(y + (2.0 * scale).round());
                    y += sep_gap;
                    sections.push(PaletteSection {
                        y,
                        height: hdr_h,
                        title: crate::i18n::t(crate::i18n::S::PaletteCommandsHeader),
                        tasks: false,
                        separator: true,
                    });
                    y += hdr_h;
                },
                _ => {},
            }
        }
        rows.push(Rect::new(x, y, w, row_h));
        y += row_h;
        if is_task {
            tasks_end = Some(y + (2.0 * scale).round());
        }
        prev_was_task = Some(is_task);
    }

    let h = if n > 0 { (y - top) + 4.0 * scale } else { input_h };
    let rect = Rect::new(x, top, w, h);
    let tasks_box = match (tasks_start, tasks_end) {
        (Some(y0), Some(y1)) if y1 > y0 => Some(Rect::new(x + 4.0 * scale, y0, w - 8.0 * scale, y1 - y0)),
        _ => None,
    };
    PaletteLayout { rect, rows, sections, tasks_box }
}

/// `hover` is the visible row index under the pointer (tinted lighter than the selected row).
/// Rendered in the system font like macOS command palettes, with shortcuts as keycaps.
pub fn draw_palette(
    ctx: &mut Ctx,
    layout: &PaletteLayout,
    pal: &Palette,
    scroll: usize,
    hover: Option<usize>,
    win: (f32, f32),
) {
    const UI: u8 = font::UI;
    const UI_SM: u8 = font::UI | font::SMALL;
    let theme = ctx.theme;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let ui = ctx.fonts.cell(UI);
    let ui_sm = ctx.fonts.cell(UI_SM);
    ctx.frame.rect(L_TOP, 0.0, 0.0, win.0, win.1, Color([0.0, 0.0, 0.0, if theme.dark { 0.35 } else { 0.12 }]));
    let r = layout.rect;
    let bg = if theme.dark { Color::hex("#0a0a0a").unwrap() } else { theme.bg };
    ctx.rect(L_TOP, r, bg);
    ctx.border(L_TOP, r, ctx.scale.round().max(1.0), theme.border);
    // Leading markers ("›", "$") occupy a fixed column so text following them stays aligned
    // across rows in the proportional font.
    let mark_x = r.x + 1.5 * cw;
    let text_x = (mark_x + ctx.text_width_in("$ ", UI).max(ctx.text_width_in("› ", UI))).round();
    let right = r.x + r.w - 1.5 * cw;
    let input_h = (ch * 2.2).round();
    let ty = r.y + ((input_h - ui.h) / 2.0).round();
    ctx.text(L_TOP, mark_x, ty, "›", theme.accent, UI);
    let shown =
        if pal.query.is_empty() { crate::i18n::t(crate::i18n::S::PalettePlaceholder) } else { pal.query.as_str() };
    let color = if pal.query.is_empty() { theme.muted } else { theme.fg };
    let shown = ctx.fit(shown, right - text_x, UI);
    let end = ctx.text(L_TOP, text_x, ty, &shown, color, UI);
    let caret_x = if pal.query.is_empty() { text_x } else { end };
    ctx.frame.rect(L_TOP, caret_x.round() + 1.0, ty, (1.5 * ctx.scale).round(), ui.h, theme.accent);
    let sep = ctx.scale.round().max(1.0);
    if !layout.rows.is_empty() {
        ctx.frame.rect(L_TOP, r.x, r.y + input_h, r.w, sep, theme.border);
    }
    // Highlighted box for project tasks.
    if let Some(tb) = layout.tasks_box {
        let radius = (6.0 * ctx.scale).round();
        ctx.rounded(L_TOP, tb, radius, theme.accent.alpha(if theme.dark { 0.07 } else { 0.06 }));
    }
    for sec in &layout.sections {
        if sec.separator {
            ctx.frame.rect(
                L_TOP,
                r.x + 8.0 * ctx.scale,
                sec.y - (3.0 * ctx.scale).round(),
                r.w - 16.0 * ctx.scale,
                sep,
                theme.border,
            );
        }
        let sy = sec.y + ((sec.height - ui_sm.h) / 2.0).round();
        let sc = if sec.tasks { theme.accent } else { theme.muted };
        ctx.text(L_TOP, mark_x, sy, sec.title, sc, UI_SM);
    }
    // Prefix each task with its runner's logo (bun, pnpm, cargo…) or, if none exists (make),
    // a pill with its name. Task names all start at the same column.
    let pad_x = (5.0 * ctx.scale).round();
    let pill_h = (ui_sm.h + 4.0 * ctx.scale).round();
    let logo_px = (ui.h * 0.9).round();
    let lead_w = (0..layout.rows.len())
        .filter_map(|i| match pal.item(scroll + i)? {
            Item::Task(task) => Some(match crate::techs::of_runner(task.runner) {
                Some(_) => logo_px,
                None => (ctx.text_width_in(task.runner, UI_SM) + 2.0 * pad_x).round(),
            }),
            _ => None,
        })
        .fold(0.0, f32::max);
    for (i, row) in layout.rows.iter().enumerate() {
        let idx = scroll + i;
        let Some(item) = pal.item(idx) else { break };
        let selected = idx == pal.selected;
        let tint = if selected {
            0.16
        } else if hover == Some(i) {
            0.08
        } else {
            0.0
        };
        if tint > 0.0 {
            ctx.rect(
                L_TOP,
                Rect::new(row.x + 4.0 * ctx.scale, row.y, row.w - 8.0 * ctx.scale, row.h),
                theme.accent.alpha(tint),
            );
        }
        let ty = row.y + ((row.h - ui.h) / 2.0).round();
        match item {
            Item::Task(task) => {
                if let Some(tech) = crate::techs::of_runner(task.runner) {
                    let y = row.y + ((row.h - logo_px) / 2.0).round();
                    let (ink, own) = ctx.renderer.tech_logo(tech, logo_px as u32);
                    if let Some(g) = ink {
                        ctx.frame.glyph(L_TOP, &g, mark_x, y, theme.fg);
                    }
                    if let Some(g) = own {
                        ctx.frame.glyph(L_TOP, &g, mark_x, y, theme.fg);
                    }
                } else {
                    let pill_w = (ctx.text_width_in(task.runner, UI_SM) + 2.0 * pad_x).round();
                    let pill = Rect::new(mark_x, row.y + ((row.h - pill_h) / 2.0).round(), pill_w, pill_h);
                    let fill = theme.accent.alpha(if theme.dark { 0.22 } else { 0.16 });
                    ctx.rounded(L_TOP, pill, (4.0 * ctx.scale).round(), fill);
                    let py = pill.y + ((pill_h - ui_sm.h) / 2.0).round();
                    ctx.text(L_TOP, pill.x + pad_x, py, task.runner, theme.accent, UI_SM);
                }

                let name_x = (mark_x + lead_w + 8.0 * ctx.scale).round();
                let hint = item.hint();
                let max_hint = ((right - name_x) * 0.48).max(cw * 6.0);
                let hint_fit = ctx.fit(hint, max_hint, UI_SM);
                let hint_w = ctx.text_width_in(&hint_fit, UI_SM);
                let label = ctx.fit(&task.name, (right - hint_w - 2.0 * cw - name_x).max(cw), UI);
                ctx.text(L_TOP, name_x, ty, &label, theme.fg, UI);
                ctx.text(
                    L_TOP,
                    (right - hint_w).round(),
                    row.y + ((row.h - ui_sm.h) / 2.0).round(),
                    &hint_fit,
                    theme.muted,
                    UI_SM,
                );
            },
            Item::Layout(_) | Item::Worktree(_) | Item::Snippet(_) | Item::Ssh(_) => {
                let hint_w = ctx.text_width_in(item.hint(), UI_SM);
                let label = ctx.fit(item.label(), (right - hint_w - 2.0 * cw - text_x).max(cw), UI);
                ctx.text(L_TOP, text_x, ty, &label, theme.fg, UI);
                ctx.text(
                    L_TOP,
                    (right - hint_w).round(),
                    row.y + ((row.h - ui_sm.h) / 2.0).round(),
                    item.hint(),
                    theme.accent,
                    UI_SM,
                );
            },
            Item::Action { .. } => {
                let hint_w = ctx.keys_width(item.hint());
                let label = ctx.fit(item.label(), (right - hint_w - 2.0 * cw - text_x).max(cw), UI);
                ctx.text(L_TOP, text_x, ty, &label, if tint > 0.0 { theme.fg } else { theme.fg.alpha(0.85) }, UI);
                let under = bg.mix(theme.accent, tint);
                let fg = if tint > 0.0 { theme.fg.mix(theme.muted, 0.3) } else { theme.muted };
                ctx.keys(L_TOP, item.hint(), right, row.y + row.h / 2.0, under, fg);
            },
            Item::History(_) => {
                let hint_w = ctx.text_width_in(item.hint(), UI);
                ctx.text(L_TOP, mark_x, ty, "$", theme.muted, UI);
                let label = ctx.fit(item.label(), (right - hint_w - 2.0 * cw - text_x).max(cw), UI);
                ctx.text(L_TOP, text_x, ty, &label, if tint > 0.0 { theme.fg } else { theme.fg.alpha(0.85) }, UI);
                ctx.text(L_TOP, (right - hint_w).round(), ty, item.hint(), theme.muted, UI);
            },
        }
    }
}

/// `k`: visibility (0 to 1); `rise`: remaining upward slide distance (0 to 1).
pub fn draw_toast(ctx: &mut Ctx, text: &str, win: (f32, f32), k: f32, rise: f32) {
    let mark = ctx.frame.mark();
    let theme = ctx.theme;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let s = ctx.scale;
    let pad = (2.0 * cw).round();
    // System font, matching agent notifications.
    let ui = ctx.fonts.cell(font::UI);
    // Wrap text that does not fit on one line (long path, error message).
    let lines = crate::home::wrap(ctx.fonts, text, (win.0 - 4.0 * pad).max(8.0 * cw), font::UI);
    let lines: Vec<&str> = lines.into_iter().map(|(a, b)| text[a..b].trim_end()).collect();
    let text_w = lines.iter().map(|l| ctx.text_width_in(l, font::UI)).fold(0.0, f32::max);
    let w = (text_w + 2.0 * pad).round();
    let line_h = (ch * 2.2).round();
    let step = (ui.h * 1.25).round();
    let h = line_h + step * (lines.len() - 1) as f32;
    let dy = (rise * 10.0 * s).round();
    let r = Rect::new(((win.0 - w) / 2.0).round(), (win.1 - h - 20.0 * s).round() + dy, w, h);
    let radius = (line_h / 2.0).round();
    // Matches agent toasts: slightly elevated fill and thin border; inverted in light themes.
    if theme.dark {
        let line = s.round().max(1.0);
        let outer = Rect::new(r.x - line, r.y - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, outer, radius + line, theme.border);
    }
    ctx.rounded(L_TOP, r, radius, Color::hex(if theme.dark { "#161616" } else { "#171717" }).unwrap());
    let tc = if theme.dark { theme.fg } else { Color::hex("#ffffff").unwrap() };
    for (i, line) in lines.into_iter().enumerate() {
        let y = (r.y + (line_h - ui.h) / 2.0).round() + step * i as f32;
        ctx.text(L_TOP, r.x + pad, y, line, tc, font::UI);
    }
    if k < 1.0 {
        ctx.frame.fade_since(mark, k.max(0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;
    use crate::pane::{term_config, Dims};
    use crate::scanner::Scanner;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn with_fonts<R>(scale: f32, f: impl FnOnce(&Fonts) -> R) -> R {
        // libtest spawns one thread per test. Three use 2x, while only one needs 1x.
        // On Windows, DirectWrite objects are bound to the thread that created them.
        #[cfg(unix)]
        if scale == 2.0 {
            static RETINA: std::sync::Mutex<Option<Fonts>> = std::sync::Mutex::new(None);
            let mut fonts = RETINA.lock().unwrap_or_else(|e| e.into_inner());
            return f(fonts.get_or_insert_with(|| Fonts::new(None, 13.0, scale, 1.2).unwrap()));
        }
        f(&Fonts::new(None, 13.0, scale, 1.2).unwrap())
    }

    #[test]
    fn only_full_rows_bleed_into_the_margin() {
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 6, rows: 5 }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        let sample = "\x1b[44m> test\x1b[0m\r\n──────\r\n──  ──\r\n\x1b[44mab\x1b[0mcd\x1b[44mef\x1b[0m\r\n╭────╮";
        p.advance(&mut t, sample.as_bytes());
        let edges = |r| row_edges(&t.grid()[Line(r)]);
        assert_eq!(edges(0), (Some(AnsiColor::Named(NamedColor::Blue)), None));
        assert_eq!(edges(1), (None, Some('─')));
        for r in 2..5 {
            assert_eq!(edges(r), (None, None));
        }
    }

    #[test]
    fn a_named_key_is_one_key() {
        assert_eq!(key_names("esc").collect::<Vec<_>>(), ["esc"]);
        assert_eq!(key_names("⇧⌘D").collect::<Vec<_>>(), ["⇧", "⌘", "D"]);
        assert_eq!(key_names("⌘k").collect::<Vec<_>>(), ["⌘", "k"]);
        assert_eq!(key_names("⌥⌘,").collect::<Vec<_>>(), ["⌥", "⌘", ","]);
        assert_eq!(key_names("⇧tab").collect::<Vec<_>>(), ["⇧", "tab"]);
        assert_eq!(key_names("n p").collect::<Vec<_>>(), ["n", "p"]);
    }

    #[test]
    fn chips_from_the_zsh_prompt() {
        // Output emitted by midterm.zsh's prompt in a dirty repo (PTY adds \r\n).
        // Chips are adjacent: spacing between them comes from rendering, not grid cells.
        let prompt = "\x1b]133;A\x07 \r\n\
                      \x1b]7717;chip=dir\x07 \x1b[90m  \x1b[39m~/repo \x1b]7717;chip=\x07\
                      \x1b]7717;chip=git\x07 \x1b[32m  main\x1b[39m \x1b]7717;chip=\x07\
                      \x1b]7717;chip=diff\x07 \x1b[33m\u{b1}2\x1b[39m \x1b[32m+2\x1b[39m \x1b[31m-1\x1b[39m \x1b]7717;chip=\x07\
                      \x1b]7717;chip=tech-rust-ts\x07       \x1b]7717;chip=\x07\r\n \r\n";
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 60, rows: 6 }, VoidListener);
        let (mut scanner, mut out, mut events) = (Scanner::new(), Vec::new(), Vec::new());
        scanner.feed(prompt.as_bytes(), &mut out, &mut events);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, &out);

        let theme = Theme::dark();
        let chips = prompt_chips(&t, 0, 6, 60, &theme, &Colors::default());
        let spans: Vec<(usize, usize, usize)> = chips.iter().map(|c| (c.row, c.start, c.end)).collect();
        // " ▢▢~/repo " | " ▢▢main " | " ±2 +2 -1 " | " ▢▢ ▢▢ ", below the blank row carrying
        // the separator line.
        assert_eq!(spans, vec![(1, 0, 9), (1, 10, 17), (1, 18, 27), (1, 28, 34)]);
        assert_eq!(chips[0].icon, Some((Icon::Folder, theme.ansi[8])));
        assert_eq!(chips[1].icon, Some((Icon::Branch, theme.ansi[2])));
        assert_eq!(chips[2].icon, None);
        // Diff counts with their colors and true minus sign.
        let diff = [("\u{b1}2", theme.ansi[3]), ("+2", theme.ansi[2]), ("\u{2212}1", theme.ansi[1])];
        assert_eq!(chips[2].diff, diff.map(|(s, c)| (s.to_string(), c)));
        use crate::techs::Tech;
        assert_eq!(chips[3].techs, [Some(Tech::Rust), Some(Tech::TypeScript)]);
        // Separator drops into the blank row above, not the chip row.
        assert_eq!(block_sep(&t, Line(0)), CHIP_SEP);
        assert_eq!(block_sep(&t, Line(1)), 0.0);
        // The entire prompt (blank rows, chips, and gaps) belongs to the same block.
        for line in [0, 1, 2] {
            assert_eq!(blocks::row_mark(&t, Line(line)), Some(1));
        }
        // At the very top the leading blank row is trimmed; the cursor lands where it is drawn
        // while waiting for the first prompt.
        crate::pane::trim_top_blank_rows(&mut t);
        assert_eq!(prompt_chips(&t, 0, 6, 60, &theme, &Colors::default())[0].row, 0);
        assert_eq!(t.grid().cursor.point, Point::new(Line(crate::pane::PROMPT_ROWS as i32), Column(0)));
    }

    #[test]
    fn zsh_suggestion_uses_the_ghost_color() {
        // midterm.zsh styles autosuggestions with this exact color (region_highlight → SGR 38;2).
        let zsh = include_str!("../assets/shell/midterm.zsh");
        assert!(zsh.contains("_midterm_sug_style='fg=#7e7e7f'"));
        let line = "\x1b]133;A\x07% \x1b]133;B\x07git s\x1b[38;2;126;126;127mtatus\x1b[39m\x1b[5D";
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 40, rows: 4 }, VoidListener);
        let (mut scanner, mut out, mut events) = (Scanner::new(), Vec::new(), Vec::new());
        scanner.feed(line.as_bytes(), &mut out, &mut events);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, &out);
        let fg = |c: usize| t.grid()[Line(0)][Column(c)].fg;
        assert_ne!(fg(6), GHOST);
        assert!((7..12).all(|c| fg(c) == GHOST));
        // Cursor sits at the start of the suggestion, and the row belongs to the live prompt.
        assert_eq!(t.grid().cursor.point.column, Column(7));
        assert_eq!(blocks::row_mark(&t, Line(0)), Some(1));
    }

    #[test]
    fn split_chips_are_hidden() {
        // A prompt rendered at 60 columns then narrowed to 14: reflow splits the branch chip
        // across two rows. That one is hidden and unclickable; the other two remain intact.
        let prompt = "\x1b]133;A\x07\
                      \x1b]7717;chip=dir\x07 \x1b[90m  \x1b[39m~/repo \x1b]7717;chip=\x07\
                      \x1b]7717;chip=git\x07 \x1b[32m  main\x1b[0m \x1b]7717;chip=\x07\
                      \x1b]7717;chip=diff\x07 \u{b1}2 \x1b]7717;chip=\x07\r\n \r\n";
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 60, rows: 6 }, VoidListener);
        let (mut scanner, mut out, mut events) = (Scanner::new(), Vec::new(), Vec::new());
        scanner.feed(prompt.as_bytes(), &mut out, &mut events);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, &out);
        t.resize(Dims { cols: 14, rows: 6 });

        let theme = Theme::dark();
        // The first prompt row scrolled into history: inspect with display offset 1.
        let chips = prompt_chips(&t, 1, 6, 14, &theme, &Colors::default());
        let spans: Vec<(usize, usize, usize, bool)> = chips.iter().map(|c| (c.row, c.start, c.end, c.split)).collect();
        // " ▢▢~/repo " | " ▢▢m" + "ain " | " ±2" (reflow drops the trailing space)
        assert_eq!(spans, vec![(0, 0, 9, false), (0, 10, 13, true), (1, 0, 3, true), (1, 4, 6, false)]);
    }

    #[test]
    fn clickable_chips_follow_what_is_drawn() {
        let prompt = "\x1b]133;A\x07\
                      \x1b]7717;chip=git\x07 \x1b[32m  main\x1b[39m \x1b]7717;chip=\x07\
                      \x1b]7717;chip=diff\x07 \x1b[33m\u{b1}12\x1b[39m \x1b[32m+1420\x1b[39m \x1b[31m-642\x1b[39m \x1b]7717;chip=\x07\
                      \x1b]7717;chip=tech-rust\x07    \x1b]7717;chip=\x07\r\n \r\n";
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 60, rows: 6 }, VoidListener);
        let (mut scanner, mut out, mut events) = (Scanner::new(), Vec::new(), Vec::new());
        scanner.feed(prompt.as_bytes(), &mut out, &mut events);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, &out);
        with_fonts(2.0, |fonts| {
            let (cw, ch) = (fonts.cell_w, fonts.cell_h);
            let chips = line_chips(&t, Line(0));
            let spans = chip_spans(
                &t.grid()[Line(0)],
                chips.iter().map(|c| (c.start, c.end, c.split, chip_kind(&c.link))),
                fonts,
            );
            // " ▢▢main " | " ±12 +1420 -642 " | " ▢▢ ": diff counts are narrower than their cells;
            // tech logos shift left to reclaim the slack.
            assert_eq!(chips.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>(), [(0, 7), (8, 23), (24, 27)]);
            let inset = (cw * CHIP_INSET).round();
            assert_eq!(spans[0], ChipSpan { x: cw - inset, w: 6.0 * cw, shift: 0.0 });
            assert!(spans[1].w < 14.0 * cw && spans[1].shift == 0.0);
            assert_eq!(spans[2].shift, (14.0 * cw - spans[1].w).round());

            let at = |x: f32| clickable_chip_at(&t, (0.0, 0.0), fonts, x, ch).map(|c| c.branch);
            assert_eq!(at(spans[0].x + 3.0 * cw), Some(true));
            assert_eq!(at(spans[1].x + spans[1].w / 2.0), Some(false));
            // Where the last diff cells used to be now sit the logos: not clickable.
            assert_eq!(at(spans[2].x + cw), None);
            assert_eq!(at(spans[1].x + spans[1].w + cw), None);
            // Above and below the hover rect are not clickable either.
            let r = chip_hover_rect(spans[1].x, spans[1].w, 0.0, cw, ch);
            assert!(clickable_chip_at(&t, (0.0, 0.0), fonts, spans[1].x, r.y - 1.0).is_none());
            assert!(clickable_chip_at(&t, (0.0, 0.0), fonts, spans[1].x, r.y + r.h + 1.0).is_none());
        });
    }

    #[test]
    fn title_slides_to_the_end_and_back() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |m: &Marquee, ms: u64| m.at(100.0, 1.0, t0 + Duration::from_millis(ms));
        let mut ms = Vec::new();
        track_marquees(&mut ms, Some(2), t0);
        let m = ms[0];
        // Pauses at the start, slides to the end, and holds there briefly.
        assert_eq!(at(&m, 100).0, 0.0);
        // At 40 pt/s, 100 px takes 2.5 s: halfway through it is at the midpoint.
        let delay = (MARQUEE_DELAY * 1000.0) as u64;
        let (mid, next) = at(&m, delay + 1250);
        assert!((mid - 50.0).abs() < 0.5 && next == Some(0.0), "{mid}");
        let (end, next) = at(&m, delay + 2600);
        assert_eq!(end, 100.0);
        assert!(next.is_some_and(|n| (n - (MARQUEE_HOLD_END - 0.1)).abs() < 0.01), "{next:?}");
        // A title that fits neither moves nor requests frames.
        assert_eq!(m.at(0.0, 1.0, t0 + Duration::from_secs(1)), (0.0, None));

        // On mouse leave it glides back to the start from its current offset, then stops.
        ms[0].shift = 60.0;
        let t1 = t0 + Duration::from_secs(2);
        track_marquees(&mut ms, None, t1);
        let back = ms[0];
        assert!(!back.hovered && back.from == 60.0);
        let (x, next) = back.at(100.0, 1.0, t1 + Duration::from_millis(50));
        assert!(x > 0.0 && x < 60.0 && next == Some(0.0), "{x}");
        assert_eq!(back.at(100.0, 1.0, t1 + Duration::from_secs(1)), (0.0, None));

        // Re-hovering before it returns resumes from there without waiting.
        ms[0].shift = 30.0;
        track_marquees(&mut ms, Some(2), t1 + Duration::from_millis(100));
        let again = ms[0];
        assert!(again.hovered && again.from == 30.0);
        assert!(again.at(100.0, 1.0, t1 + Duration::from_millis(150)).0 > 30.0);
    }

    #[test]
    fn space_tab_bar_layout_fits_and_shrinks() {
        with_fonts(2.0, |fonts| {
            let info = |label: &str, icons: Vec<SpaceIcon>, active: bool| TabInfo {
                key: 0,
                label: label.into(),
                active,
                activity: None,
                status: Activity::Idle,
                icons,
            };
            // Hides tools and spaces on the clean home screen.
            let hidden =
                tab_bar_layout(fonts, 2.0, 1600.0, 200.0, &[info("midterm", vec![], true)], false, false, None);
            assert!(
                hidden.tabs.is_empty() && hidden.new_space.w == 0.0 && hidden.strip.w == 0.0 && hidden.update.w == 0.0
            );
            // Even on the clean home screen, the update button shows at top-right.
            let hidden_upd = tab_bar_layout(
                fonts,
                2.0,
                1600.0,
                200.0,
                &[info("midterm", vec![], true)],
                false,
                false,
                Some("Update"),
            );
            assert!(hidden_upd.update.w > hidden_upd.update.h && hidden_upd.update.x + hidden_upd.update.w < 1600.0);

            // With a single space, hides the close button and leaves room for dragging.
            let one = tab_bar_layout(
                fonts,
                2.0,
                1800.0,
                220.0,
                &[info("midterm", vec![SpaceIcon::Agent(Agent::Claude), SpaceIcon::Icon(Icon::Terminal)], true)],
                true,
                false,
                None,
            );
            assert_eq!(one.tabs.len(), 1);
            assert_eq!(one.tabs[0].close.w, 0.0);
            assert!(one.new_space.w > 0.0);
            assert!(one.new_space.x > one.tabs[0].pill.x + one.tabs[0].pill.w);
            assert_eq!(one.strip.x + one.strip.w, one.stats.x - 2.0 * one.gap);
            assert!(one.new_space.x + one.new_space.w < one.stats.x);

            // With multiple spaces, all show close buttons and fit without overlapping right-side tools.
            let many: Vec<TabInfo> = (0..8)
                .map(|i| {
                    info(
                        &format!("proyecto-{i} · web"),
                        vec![SpaceIcon::Agent(Agent::Claude), SpaceIcon::Agent(Agent::Codex)],
                        i == 0,
                    )
                })
                .collect();
            let bar = tab_bar_layout(fonts, 2.0, 1500.0, 220.0, &many, true, false, Some("Update"));
            assert_eq!(bar.tabs.len(), 8);
            assert!(bar.update.w > bar.update.h && bar.update.x + bar.update.w < bar.stats.x);
            for hit in &bar.tabs {
                assert!(hit.close.w > 0.0);
                assert!(hit.pill.x + hit.pill.w < bar.update.x);
            }
            assert!(bar.new_space.x + bar.new_space.w <= bar.update.x);

            let mut mixed = many;
            mixed[0] = info("x", vec![], false);
            mixed[7] = info("last active project", vec![SpaceIcon::Agent(Agent::Codex)], true);
            let bar = tab_bar_layout(fonts, 2.0, 1500.0, 220.0, &mixed, true, false, Some("Update"));
            assert_eq!(bar.tabs.len(), mixed.len());
            for tab in &bar.tabs {
                assert!(tab.close.w > 0.0 && tab.close.x >= tab.pill.x);
                assert!(tab.close.x + tab.close.w <= tab.pill.x + tab.pill.w);
            }
        });
    }

    #[test]
    fn revoke_stays_visible_and_separate_from_pairing_on_narrow_windows() {
        for scale in [1.0, 2.0] {
            with_fonts(scale, |fonts| {
                for width in [360.0, 420.0, 540.0, 800.0, 1100.0] {
                    let inset = if width >= 800.0 { 260.0 } else { 110.0 } * scale;
                    let layout = |on| tab_bar_layout(fonts, scale, width * scale, inset, &[], true, on, None);
                    let bar = layout(true);
                    let off = layout(false);
                    assert_eq!(off.revoke.w, 0.0);
                    assert!(bar.revoke.w > bar.revoke.h && bar.revoke.x >= inset);
                    assert!(bar.revoke.x + bar.revoke.w < bar.remote.x);
                    assert!(bar.revoke.x + bar.revoke.w < off.remote.x);
                    for tool in [bar.new_space, bar.stats, bar.procs, bar.ports] {
                        assert!(tool.x + tool.w <= bar.revoke.x);
                    }
                    if width >= 800.0 {
                        assert!(bar.remote.w > bar.remote.h);
                    }
                }
            });
        }
    }

    #[test]
    fn top_scroll_fade_covers_slack_and_stays_steady_across_resize() {
        let r = Rect::new(0.0, 68.0, 600.0, 900.0);
        let body_top = 70.0;
        let ch = 40.0;
        // Without padding, with 34 px slack or none, the band starts below the separator and
        // keeps the same height so lines emerge smoothly across resizes.
        assert_eq!(top_scroll_fade_band(r, body_top, 102.0, 0.0, ch), (70.0, 54.0));
        assert_eq!(top_scroll_fade_band(r, body_top, 68.0, 0.0, ch), (70.0, 54.0));
        // With padding (16 pt at 2x), covers the padding and blends into the first visible row.
        assert_eq!(top_scroll_fade_band(r, body_top, 100.0, 32.0, 32.0), (70.0, 32.0 + 1.35 * 32.0));
        // In a very short pane with large padding, never exceeds 32% of height and the clip top
        // rises with it so no text is left unfaded.
        let small = Rect::new(0.0, 0.0, 400.0, 160.0);
        let (y0, h) = top_scroll_fade_band(small, 2.0, 120.0, 100.0, 32.0);
        assert!((h - 158.0 * 0.32).abs() < 1e-4);
        assert!((y0 - (120.0 - h)).abs() < 1e-4);
    }
}
