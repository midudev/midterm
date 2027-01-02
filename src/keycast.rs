//! Live mode: displays pressed keys at the bottom center of the window (like KeyCastr), so
//! viewers watching a video can see which shortcut you used.
//!
//! Shortcuts and special keys always appear as keycaps (`⌃` `C`, `⌘` `T`, `esc`). Typed text
//! only appears as text where it is already visible on screen (the shell prompt, command
//! palette, search bar…): never input typed inside a program, which might be a hidden password.
//! While a program is reading a password (`sudo`, `ssh`), nothing is shown.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::L_TOP;

/// How long the overlay stays visible after the last key and how long it takes to fade out.
const HOLD: Duration = Duration::from_millis(1600);
const FADE: Duration = Duration::from_millis(320);
/// One fade step (60 per second).
const STEP: Duration = Duration::from_millis(16);
/// Typing with pauses shorter than this is grouped together, and a repeated key counts "×2".
const JOIN: Duration = Duration::from_millis(1200);
const MAX_ITEMS: usize = 6;
/// Only the tail of typed text is shown.
const MAX_TEXT: usize = 28;
/// How much of the current line is kept in memory for secret detection.
const MAX_LINE: usize = 2048;
/// And the most recent positions where it could have started.
const MAX_STARTS: usize = 8;

/// What is recorded for a keypress.
#[derive(Debug, PartialEq, Eq)]
pub enum Cast {
    /// Modifiers (⌃⌥⇧⌘, in macOS order) and the key ("T", "↩", "esc").
    Keys(String, String),
    /// Typed text.
    Text(String),
}

enum Item {
    Keys { mods: String, key: String, times: u32 },
    Text(Vec<Typed>),
}

/// A typed character and its position in `Keycast::line`. Once redacted, it stays redacted.
struct Typed {
    c: char,
    at: usize,
    hidden: bool,
}

/// The visible representation of typed text.
fn label(t: &[Typed]) -> String {
    t.iter().map(|k| if k.hidden { '•' } else { k.c }).collect()
}

#[derive(Default)]
pub struct Keycast {
    items: VecDeque<Item>,
    last: Option<Instant>,
    /// The entire line currently being typed: the overlay only shows the tail, and from
    /// `export TOKEN=abc123` we must not leave `abc123` visible without knowing it is a secret.
    line: Vec<char>,
    /// Positions where the current input could have started: after moving elsewhere with an arrow
    /// key or Esc, earlier text may belong to the same command or something else. We check from all.
    starts: Vec<usize>,
}

impl Keycast {
    pub fn push(&mut self, cast: Cast) {
        let now = Instant::now();
        let recent = self.last.is_some_and(|t| now < t + JOIN);
        // If it already faded out, start fresh.
        if self.last.is_none_or(|t| now >= t + HOLD + FADE) {
            self.items.clear();
        }
        self.last = Some(now);
        match &cast {
            Cast::Keys(mods, key) => self.key(mods, key),
            Cast::Text(t) => self.line.extend(t.chars()),
        }
        let end = self.line.len();
        match (cast, self.items.back_mut()) {
            (Cast::Keys(m, k), Some(Item::Keys { mods, key, times })) if recent && *mods == m && *key == k => {
                *times += 1;
            },
            (Cast::Text(t), Some(Item::Text(s))) if recent => s.extend(typed(&t, end)),
            (Cast::Keys(mods, key), _) => self.items.push_back(Item::Keys { mods, key, times: 1 }),
            (Cast::Text(t), _) => self.items.push_back(Item::Text(typed(&t, end))),
        }
        while self.items.len() > MAX_ITEMS {
            self.items.pop_front();
        }
        self.hide();
    }

    /// A non-character key: deletes, ends the line, or may move the cursor elsewhere.
    fn key(&mut self, mods: &str, key: &str) {
        match (mods, key) {
            ("", "⌫") => {
                self.line.pop();
            },
            ("", "↩") | ("⌃", "C" | "D" | "U") => {
                self.line.clear();
                self.starts.clear();
                // Previously shown text does not belong to the new line.
                for t in self.items.iter_mut().filter_map(|i| if let Item::Text(t) = i { Some(t) } else { None }) {
                    t.iter_mut().for_each(|k| k.at = usize::MAX);
                }
            },
            _ => {
                if self.starts.last() != Some(&self.line.len()) {
                    self.starts.push(self.line.len());
                }
                let excess = self.starts.len().saturating_sub(MAX_STARTS);
                self.starts.drain(..excess);
            },
        }
    }

    /// Redacts secrets from the visible text and keeps only the tail of each text item.
    fn hide(&mut self) {
        let excess = self.line.len().saturating_sub(MAX_LINE);
        let mut hidden = vec![false; self.line.len()];
        for &s in std::iter::once(&0).chain(&self.starts).filter(|s| **s < self.line.len()) {
            for r in crate::redact::secrets(&self.line[s..]) {
                hidden[s + r.start..s + r.end].fill(true);
            }
        }
        for item in &mut self.items {
            let Item::Text(t) = item else { continue };
            let cut = t.len().saturating_sub(MAX_TEXT);
            t.drain(..cut);
            for k in t {
                k.hidden |= hidden.get(k.at).copied().unwrap_or(false);
                k.at = if k.at == usize::MAX { k.at } else { k.at.saturating_sub(excess) };
            }
        }
        self.line.drain(..excess);
        self.starts.iter_mut().for_each(|s| *s = s.saturating_sub(excess));
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Opacity (0–1), a counter that increments with each fade step, and when the next frame is
    /// due. Returns `None` if nothing is visible.
    pub fn state(&self, now: Instant) -> Option<(f32, u64, Instant)> {
        let t = self.last.filter(|_| !self.items.is_empty())?;
        let hold_end = t + HOLD;
        if now < hold_end {
            return Some((1.0, 0, hold_end));
        }
        let gone = hold_end + FADE;
        // Without animations, disappear immediately without fading.
        if now >= gone || crate::anim::off() {
            return None;
        }
        let step = ((now - hold_end).as_millis() / STEP.as_millis()) as u64 + 1;
        let x = (step as f32 * STEP.as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        let next = (hold_end + STEP * step as u32).min(gone);
        Some(((1.0 - x).powi(2), step, next))
    }
}

/// The characters of `t`, ending at position `end` in the line.
fn typed(t: &str, end: usize) -> Vec<Typed> {
    let start = end - t.chars().count();
    t.chars().enumerate().map(|(i, c)| Typed { c, at: start + i, hidden: false }).collect()
}

/// Classifies a keypress to record (excluding standalone modifier keys).
pub fn classify(ev: &KeyEvent, m: ModifiersState) -> Option<Cast> {
    let mut mods = String::new();
    for (on, c) in [(m.control_key(), '⌃'), (m.alt_key(), '⌥'), (m.shift_key(), '⇧'), (m.super_key(), '⌘')] {
        if on {
            mods.push(c);
        }
    }
    let chord = m.control_key() || m.super_key();
    if let Key::Named(n) = &ev.logical_key {
        if *n == NamedKey::Space {
            return Some(if chord || m.alt_key() { Cast::Keys(mods, "space".into()) } else { Cast::Text(" ".into()) });
        }
        return named(*n).map(|k| Cast::Keys(mods, k));
    }
    if !chord {
        if let Some(t) = ev.text.as_deref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) {
            return Some(Cast::Text(t.to_string()));
        }
    }
    match ev.key_without_modifiers().as_ref() {
        Key::Character(s) => Some(Cast::Keys(mods, s.to_uppercase())),
        _ => None,
    }
}

fn named(n: NamedKey) -> Option<String> {
    let s = match n {
        NamedKey::Enter => "↩",
        NamedKey::Tab => "⇥",
        NamedKey::Backspace => "⌫",
        NamedKey::Delete => "⌦",
        NamedKey::Escape => "esc",
        NamedKey::ArrowUp => "↑",
        NamedKey::ArrowDown => "↓",
        NamedKey::ArrowLeft => "←",
        NamedKey::ArrowRight => "→",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pg↑",
        NamedKey::PageDown => "pg↓",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        _ => return None,
    };
    Some(s.to_string())
}

// ───────────────────────── Drawing ─────────────────────────

struct Metrics {
    /// Height (and minimum width) of each keycap.
    side: f32,
    cap: f32,
    icon: u32,
    gap: f32,
    pad: f32,
}

fn metrics(ctx: &mut Ctx) -> Metrics {
    let s = ctx.scale;
    let ch = ctx.fonts.cell_h;
    let cap = ctx.renderer.glyph(ctx.fonts, 'H', font::REGULAR).map(|g| g.top).unwrap_or((ch * 0.6).round());
    let side = (cap * 2.1).round();
    let mut icon = (cap * 1.5).round();
    if (side - icon) % 2.0 != 0.0 {
        icon += 1.0;
    }
    Metrics { side, cap, icon: icon as u32, gap: (4.0 * s).round(), pad: (10.0 * s).round() }
}

/// Width of a keycap with `label`.
fn cap_width(ctx: &Ctx, m: &Metrics, label: &str) -> f32 {
    if label.chars().count() <= 1 {
        m.side
    } else {
        (ctx.text_width(label) + m.side * 0.7).round().max(m.side)
    }
}

/// Width of a shortcut's keycaps plus "×N" when repeated.
fn keys_width(ctx: &Ctx, m: &Metrics, mods: &str, key: &str, times: u32) -> f32 {
    let n = mods.chars().count() as f32;
    let mut w = n * (m.side + m.gap) + cap_width(ctx, m, key);
    if times > 1 {
        w += m.gap * 2.0 + ctx.text_width(&format!("×{times}"));
    }
    w
}

fn item_width(ctx: &Ctx, m: &Metrics, item: &Item) -> f32 {
    match item {
        Item::Keys { mods, key, times } => keys_width(ctx, m, mods, key, *times),
        Item::Text(t) => ctx.text_width(&label(t)),
    }
}

struct Ink {
    fill: Color,
    edge: Color,
    fg: Color,
    muted: Color,
}

/// Draws a keycap at `x` with `label`, vertically centered in the row starting at `y`.
fn draw_cap(ctx: &mut Ctx, m: &Metrics, ink: &Ink, x: f32, y: f32, label: &str) -> f32 {
    let w = cap_width(ctx, m, label);
    let line = (ctx.scale * 0.5).round().max(1.0);
    let radius = (m.side * 0.22).round();
    let r = Rect::new(x, y, w, m.side);
    ctx.rounded(L_TOP, r, radius, ink.edge);
    // Slightly thicker bottom border for a raised keycap bevel.
    let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 3.0 * line);
    ctx.rounded(L_TOP, inner, radius - line, ink.fill);
    let mut chars = label.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => {
            if let Some(g) = Icon::for_key(c).and_then(|i| ctx.renderer.icon(i, m.icon)) {
                let o = ((m.side - m.icon as f32) / 2.0).round();
                ctx.frame.glyph(L_TOP, &g, x + o, y + o, ink.fg);
            } else if let Some(g) = ctx.renderer.glyph(ctx.fonts, c, font::REGULAR) {
                let gx = (x + (w - g.w) / 2.0 - g.left).round();
                // Letters and digits aligned to the centered cap-height baseline; symbols
                // (↩ ⌫ ←) centered by their ink bounds.
                let baseline = if c.is_alphanumeric() {
                    (y + (m.side + m.cap) / 2.0).round()
                } else {
                    (y + (m.side - g.h) / 2.0 + g.top).round()
                };
                ctx.frame.glyph(L_TOP, &g, gx, baseline, ink.fg);
            }
        },
        _ => {
            let tw = ctx.text_width(label);
            let ty = (y + (m.side - ctx.fonts.cell_h) / 2.0).round();
            ctx.text(L_TOP, (x + (w - tw) / 2.0).round(), ty, label, ink.fg, font::REGULAR);
        },
    }
    w
}

/// Draws the latest keystrokes at the bottom center of the window. Returns the height occupied
/// from the bottom edge (to shift the bottom toast upward if present), or 0.
pub fn draw(ctx: &mut Ctx, kc: &Keycast, win: (f32, f32), now: Instant) -> f32 {
    let Some((alpha, _, _)) = kc.state(now) else { return 0.0 };
    let m = metrics(ctx);
    let s = ctx.scale;
    let theme = ctx.theme;
    let space = (12.0 * s).round();
    let hpad = (16.0 * s).round();
    // Most recent items that fit within the window.
    let room = win.0 - 2.0 * (24.0 * s).round() - 2.0 * hpad;
    let widths: Vec<f32> = kc.items.iter().map(|it| item_width(ctx, &m, it)).collect();
    let mut first = widths.len();
    let mut total = 0.0;
    while first > 0 {
        let add = widths[first - 1] + if first < widths.len() { space } else { 0.0 };
        if total + add > room && first < widths.len() {
            break;
        }
        total += add;
        first -= 1;
    }
    let h = m.side + 2.0 * m.pad;
    let w = (total + 2.0 * hpad).round();
    let bottom = (28.0 * s).round();
    let r = Rect::new(((win.0 - w) / 2.0).round(), (win.1 - bottom - h).round(), w, h);
    let radius = (h * 0.32).round();
    // Like the bottom toast: always dark so it remains legible over any theme.
    let bg = Color::hex("#161616").unwrap();
    if theme.dark {
        let line = s.round().max(1.0);
        let outer = Rect::new(r.x - line, r.y - line, r.w + 2.0 * line, r.h + 2.0 * line);
        ctx.rounded(L_TOP, outer, radius + line, theme.border.alpha(alpha));
    }
    ctx.rounded(L_TOP, r, radius, bg.alpha(0.96 * alpha));
    let white = Color::hex("#ededed").unwrap();
    let ink = Ink {
        fill: bg.mix(white, 0.10).alpha(alpha),
        edge: bg.mix(white, 0.24).alpha(alpha),
        fg: white.alpha(alpha),
        muted: white.mix(bg, 0.45).alpha(alpha),
    };
    let y = r.y + m.pad;
    let mut x = r.x + hpad;
    for item in kc.items.iter().skip(first) {
        match item {
            Item::Keys { mods, key, times } => {
                for c in mods.chars() {
                    x += draw_cap(ctx, &m, &ink, x, y, &c.to_string()) + m.gap;
                }
                x += draw_cap(ctx, &m, &ink, x, y, key);
                if *times > 1 {
                    let ty = (y + (m.side - ctx.fonts.cell_h) / 2.0).round();
                    x = ctx.text(L_TOP, x + 2.0 * m.gap, ty, &format!("×{times}"), ink.muted, font::REGULAR);
                }
            },
            Item::Text(t) => {
                let ty = (y + (m.side - ctx.fonts.cell_h) / 2.0).round();
                x = ctx.text(L_TOP, x, ty, &label(t), ink.fg, font::REGULAR);
            },
        }
        x += space;
    }
    bottom + h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_text_and_counts_repeats() {
        let mut k = Keycast::default();
        k.push(Cast::Text("gi".into()));
        k.push(Cast::Text("t".into()));
        k.push(Cast::Keys(String::new(), "↩".into()));
        k.push(Cast::Keys("⌘".into(), "T".into()));
        k.push(Cast::Keys("⌘".into(), "T".into()));
        let got: Vec<String> = k
            .items
            .iter()
            .map(|i| match i {
                Item::Text(t) => label(t),
                Item::Keys { mods, key, times } => format!("{mods}{key}×{times}"),
            })
            .collect();
        assert_eq!(got, ["git", "↩×1", "⌘T×2"]);
    }

    #[test]
    fn keeps_the_end_of_long_text_and_few_items() {
        let mut k = Keycast::default();
        k.push(Cast::Text("a".repeat(40)));
        k.push(Cast::Text("bc".into()));
        match k.items.back() {
            Some(Item::Text(t)) => assert!(label(t).ends_with("abc") && t.len() == MAX_TEXT),
            _ => panic!(),
        }
        for i in 0..10 {
            k.push(Cast::Keys("⌃".into(), i.to_string()));
        }
        assert_eq!(k.items.len(), MAX_ITEMS);
    }

    /// What the overlay shows after typing `parts`: `<⌫>` is a key and everything else is typed char by char.
    fn shown(parts: &[&str]) -> Vec<String> {
        let mut k = Keycast::default();
        for p in parts {
            match p.strip_prefix('<').and_then(|p| p.strip_suffix('>')) {
                Some(key) => k.push(Cast::Keys(String::new(), key.into())),
                None => p.chars().for_each(|c| k.push(Cast::Text(c.to_string()))),
            }
        }
        k.items.iter().filter_map(|i| if let Item::Text(t) = i { Some(label(t)) } else { None }).collect()
    }

    #[test]
    fn a_typed_secret_stays_hidden_when_its_name_is_cut_off() {
        let got = shown(&["export OPENAI_API_KEY=hunter2hunter2hunter2hunter2hunter2 x"]);
        assert_eq!(got, [format!("{} x", "•".repeat(MAX_TEXT - 2))]);
        // Also when continuing after deleting, moving, or pausing: still part of the same line.
        assert_eq!(shown(&["TOKEN=abc", "<⌫>", "d123"]), ["TOKEN=•••", "••••"]);
        assert_eq!(shown(&["TOKEN=ab", "<←>", "cd"]), ["TOKEN=••", "••"]);
        assert_eq!(shown(&["T", "<⌫>", "TOKEN=abc"]), ["T", "TOKEN=•••"]);
        let mut k = Keycast::default();
        k.push(Cast::Text("TOKEN=abc".into()));
        k.last = k.last.map(|t| t - JOIN - Duration::from_millis(1));
        k.push(Cast::Text("def".into()));
        k.last = k.last.map(|t| t - HOLD - FADE);
        k.push(Cast::Text("ghi".into()));
        assert!(matches!(k.items.back(), Some(Item::Text(t)) if label(t) == "•••"));
        // Text before moving elsewhere does not corrupt the key name of what follows.
        assert_eq!(shown(&["x", "<esc>", "token=abc"])[1], "token=•••");
        // A new line resets the context.
        assert_eq!(shown(&["TOKEN=abc", "<↩>", "git status"]), ["TOKEN=•••", "git status"]);
        // A very long line neither grows unboundedly nor loses track.
        let long = format!("{} TOKEN=abc", "a ".repeat(MAX_LINE));
        assert!(shown(&[&long])[0].ends_with("TOKEN=•••"));
    }

    #[test]
    fn fades_then_goes() {
        let mut k = Keycast::default();
        k.push(Cast::Text("x".into()));
        let t = k.last.unwrap();
        assert_eq!(k.state(t).map(|s| (s.0, s.1)), Some((1.0, 0)));
        let mid = k.state(t + HOLD + FADE / 2).unwrap();
        assert!(mid.0 > 0.0 && mid.0 < 1.0 && mid.1 > 0);
        assert!(k.state(t + HOLD + FADE).is_none());
    }
}
