//! Terminal view mirrored to the phone: grid rows encoded as text with style runs, sending only
//! what changed since the last frame.
//!
//! Each row is either plain text or `[text, [len, fg, bg, flags]…]` (`len` in UTF-16 code units,
//! matching JavaScript string indexing; `fg` and `bg` as `0xRRGGBB` or `-1` for theme defaults).
//! The phone stores history + screen, where the last `rows` lines are the screen. When content
//! scrolls up, we report how many lines (`scroll`) and send only changed rows indexed from the
//! top of the screen (negative indices are lines that just scrolled into history).

use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Term, TermMode};
use serde_json::{json, Value};

use crate::config::{Color, Theme};
use crate::pane::Shared;

/// Initial history lines sent on open (the rest is fetched on scroll up).
const FIRST_HISTORY: usize = 300;
/// Number of history lines sent per older-history request.
pub const OLDER_PAGE: usize = 300;
/// Trigger a full reset if the screen scrolls more than this between snapshots.
const MAX_SCROLL: usize = 400;
/// Byte budgets for screen rows and history in a single message. Both the relay and the phone
/// drop connections on messages over 8 MiB, which would cause an infinite resend loop on
/// reconnect. A 500 × 200 screen with unique colors per cell takes ~3 MB.
const SCREEN_BYTES: usize = 4 << 20;
const HISTORY_BYTES: usize = 1 << 20;
/// Maximum combining marks sent per cell (diacritics, emoji joiners). Real-world clusters stay
/// under ten; a program can pile up thousands.
const MAX_MARKS: usize = 16;

const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const UNDERLINE: u8 = 4;
const DIM: u8 = 8;
const STRIKE: u8 = 16;
const CURSOR: u8 = 64;

/// A pane currently being mirrored to a phone.
pub struct Mirror {
    pub pane: usize,
    pub shared: Arc<FairMutex<Shared>>,
    pub theme: Theme,
    /// Whether the pane was resized to fit the phone width.
    pub fit: bool,
    cols: usize,
    rows: usize,
    alt: bool,
    hist: usize,
    /// Hash of each screen row currently held by the phone.
    prev: Vec<u64>,
    seen: Option<Option<Instant>>,
}

impl Mirror {
    pub fn new(pane: usize, shared: Arc<FairMutex<Shared>>, theme: Theme, fit: bool) -> Mirror {
        Mirror { pane, shared, theme, fit, cols: 0, rows: 0, alt: false, hist: 0, prev: Vec::new(), seen: None }
    }

    /// Diff to send to the phone since the last snapshot, or `None` if nothing changed.
    pub fn frame(&mut self) -> Option<Value> {
        let shared = self.shared.clone();
        let s = shared.lock();
        let term = &s.term;
        let (cols, rows) = (term.columns(), term.screen_lines());
        let alt = term.mode().contains(TermMode::ALT_SCREEN);
        let hist = if alt { 0 } else { term.grid().history_size() };
        let first = self.seen.is_none();
        if !first && self.seen == Some(s.last_output) && cols == self.cols && rows == self.rows && alt == self.alt {
            return None;
        }
        self.seen = Some(s.last_output);
        let reset = first || cols != self.cols || rows != self.rows || alt != self.alt || hist < self.hist;
        let cursor = cursor(term);
        let hashes: Vec<u64> = (0..rows).map(|r| row_hash(term, Line(r as i32), cursor)).collect();
        if reset {
            return Some(self.reset(term, cols, rows, alt, hist, cursor, hashes));
        }
        let mut k = hist - self.hist;
        if k == 0 && hist > 0 {
            // Scrollback is full so history_size no longer grows as text scrolls. Find the shift
            // where the previous screen aligns with the current one.
            k = shifted(&self.prev, &hashes, empty_hash());
        }
        if k > MAX_SCROLL || k > hist {
            return Some(self.reset(term, cols, rows, alt, hist, cursor, hashes));
        }
        let mut changed = Vec::new();
        // Lines that just scrolled into history (oldest to newest).
        for j in (1..=k).rev() {
            let line = Line(-(j as i32));
            let before = (k - j < rows).then(|| self.prev.get(k - j).copied()).flatten();
            if before != Some(row_hash(term, line, None)) {
                changed.push((line, None));
            }
        }
        let blank = empty_hash();
        for (i, h) in hashes.iter().enumerate() {
            let before = self.prev.get(i + k).copied().unwrap_or(blank);
            if before != *h {
                changed.push((Line(i as i32), cursor));
            }
        }
        self.prev = hashes;
        self.hist = hist;
        if k == 0 && changed.is_empty() {
            return None;
        }
        let set = screen_rows(term, &self.theme, changed);
        Some(json!({ "t": "screen", "pane": self.pane, "scroll": k, "set": set }))
    }

    #[allow(clippy::too_many_arguments)]
    fn reset<T>(
        &mut self,
        term: &Term<T>,
        cols: usize,
        rows: usize,
        alt: bool,
        hist: usize,
        cursor: Option<(usize, usize)>,
        hashes: Vec<u64>,
    ) -> Value {
        let history = history_rows(term, &self.theme, 1, hist.min(FIRST_HISTORY));
        let set = screen_rows(term, &self.theme, (0..rows).map(|r| (Line(r as i32), cursor)));
        (self.cols, self.rows, self.alt, self.hist, self.prev) = (cols, rows, alt, hist, hashes);
        json!({
            "t": "screen", "pane": self.pane, "reset": true, "cols": cols, "rows": rows, "alt": alt,
            "fit": self.fit, "hist": history, "set": set,
        })
    }

    /// History rows older than the `have` lines the phone already holds (oldest to newest).
    pub fn older(&self, have: usize) -> Value {
        let s = self.shared.lock();
        let term = &s.term;
        let hist = if term.mode().contains(TermMode::ALT_SCREEN) { 0 } else { term.grid().history_size() };
        let have = have.min(hist);
        let from = have + 1;
        let to = have.saturating_add(OLDER_PAGE).min(hist);
        let lines = history_rows(term, &self.theme, from, to);
        json!({ "t": "older", "pane": self.pane, "lines": lines })
    }
}

/// Encodes changed rows with their line index. If the total exceeds the budget, remaining rows
/// fall back to plain text without colors or combining marks.
fn screen_rows<T>(
    term: &Term<T>,
    theme: &Theme,
    rows: impl IntoIterator<Item = (Line, Option<(usize, usize)>)>,
) -> Vec<Value> {
    let mut left = SCREEN_BYTES;
    let row = |(line, cursor): (Line, _)| {
        let mut row = encode(term, line, theme, term.colors(), cursor);
        if size(&row) > left {
            row = plain(term, line);
        }
        left = left.saturating_sub(size(&row));
        json!([line.0, row])
    };
    rows.into_iter().map(row).collect()
}

/// Encodes history rows `from..=to` (1 is the most recent), ordered oldest to newest. Stops
/// early if the byte budget is exceeded (always sending at least one row); the phone fetches
/// the rest as the user scrolls up.
fn history_rows<T>(term: &Term<T>, theme: &Theme, from: usize, to: usize) -> Vec<Value> {
    let mut left = HISTORY_BYTES;
    let mut out = Vec::new();
    for j in from..=to {
        let row = encode(term, Line(-(j as i32)), theme, term.colors(), None);
        let n = size(&row);
        if n > left && !out.is_empty() {
            break;
        }
        left = left.saturating_sub(n);
        out.push(row);
    }
    out.reverse();
    out
}

/// Approximate serialized byte size of an encoded row.
fn size(row: &Value) -> usize {
    let text = |v: &Value| v.as_str().map_or(0, str::len) + 8;
    row.as_array().map_or_else(|| text(row), |parts| text(&parts[0]) + (parts.len() - 1) * 28)
}

/// Visible cursor position as `(row, col)`, if shown.
fn cursor<T>(term: &Term<T>) -> Option<(usize, usize)> {
    if !term.mode().contains(TermMode::SHOW_CURSOR) {
        return None;
    }
    let p = term.grid().cursor.point;
    (p.line.0 >= 0).then_some((p.line.0 as usize, p.column.0))
}

/// Finds the shift `k` (`1..rows`) where the previous rows shifted up by `k` match the current
/// rows, or `0` if ambiguous. Requires at least three non-blank matching rows.
fn shifted(prev: &[u64], now: &[u64], blank: u64) -> usize {
    let n = prev.len().min(now.len());
    if prev[..n] == now[..n] {
        return 0;
    }
    for k in 1..n {
        let a = &prev[k..n];
        let b = &now[..n - k];
        if a == b && a.iter().filter(|h| **h != blank).count() >= 3 {
            return k;
        }
    }
    0
}

fn rgb(c: Color) -> i64 {
    let v = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as i64;
    (v(c.0[0]) << 16) | (v(c.0[1]) << 8) | v(c.0[2])
}

fn empty_hash() -> u64 {
    std::hash::DefaultHasher::new().finish()
}

/// Hashes a row (text, raw colors, flags, and combining marks) to detect changes. A blank row
/// hashes to `empty_hash`, matching how the phone initializes newly scrolled-in rows.
fn row_hash<T>(term: &Term<T>, line: Line, cursor: Option<(usize, usize)>) -> u64 {
    let row = &term.grid()[line];
    let cols = term.columns();
    let mut end = cols;
    while end > 0 && blank_cell(&row[Column(end - 1)]) {
        end -= 1;
    }
    let cur = cursor.filter(|(r, _)| *r as i32 == line.0).map(|(_, c)| c);
    if end == 0 && cur.is_none() {
        return empty_hash();
    }
    let mut h = std::hash::DefaultHasher::new();
    for c in 0..end {
        let cell = &row[Column(c)];
        cell.c.hash(&mut h);
        hash_color(cell.fg, &mut h);
        hash_color(cell.bg, &mut h);
        cell.flags.bits().hash(&mut h);
        marks(cell).hash(&mut h);
    }
    cur.hash(&mut h);
    h.finish()
}

fn hash_color(c: alacritty_terminal::vte::ansi::Color, h: &mut impl Hasher) {
    use alacritty_terminal::vte::ansi::Color as AnsiColor;
    match c {
        AnsiColor::Named(n) => (0u8, n as u16).hash(h),
        AnsiColor::Indexed(i) => (1u8, i as u16).hash(h),
        AnsiColor::Spec(rgb) => (2u8, rgb.r, rgb.g, rgb.b).hash(h),
    }
}

/// Zero-width combining marks attached to the cell's base character.
fn marks(cell: &alacritty_terminal::term::cell::Cell) -> &[char] {
    let all = cell.zerowidth().unwrap_or_default();
    &all[..all.len().min(MAX_MARKS)]
}

fn blank_cell(cell: &alacritty_terminal::term::cell::Cell) -> bool {
    use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor};
    (cell.c == ' ' || cell.c == '\0')
        && cell.bg == AnsiColor::Named(NamedColor::Background)
        && !cell.flags.intersects(Flags::INVERSE | Flags::UNDERLINE | Flags::STRIKEOUT)
}

/// Encodes a single row for the phone.
fn encode<T>(term: &Term<T>, line: Line, theme: &Theme, colors: &Colors, cursor: Option<(usize, usize)>) -> Value {
    use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor};
    let row = &term.grid()[line];
    let cols = term.columns();
    let cur = cursor.filter(|(r, _)| *r as i32 == line.0).map(|(_, c)| c);
    let mut end = cols;
    while end > 0 && blank_cell(&row[Column(end - 1)]) {
        end -= 1;
    }
    if let Some(c) = cur {
        end = end.max((c + 1).min(cols));
    }
    let (dfg, dbg) = (rgb(theme.fg), rgb(theme.bg));
    let mut text = String::new();
    let mut runs: Vec<(usize, i64, i64, u8)> = Vec::new();
    for c in 0..end {
        let cell = &row[Column(c)];
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let mut fg_c = cell.fg;
        if cell.flags.contains(Flags::BOLD) && fg_c == AnsiColor::Named(NamedColor::Foreground) {
            fg_c = AnsiColor::Named(NamedColor::BrightForeground);
        }
        let mut fg = rgb(crate::draw::resolve(fg_c, theme, colors));
        let mut bg = rgb(crate::draw::resolve(cell.bg, theme, colors));
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let mut fl = 0;
        if cell.flags.contains(Flags::BOLD) {
            fl |= BOLD;
        }
        if cell.flags.contains(Flags::ITALIC) {
            fl |= ITALIC;
        }
        if cell.flags.intersects(Flags::ALL_UNDERLINES) {
            fl |= UNDERLINE;
        }
        if cell.flags.contains(Flags::DIM) {
            fl |= DIM;
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            fl |= STRIKE;
        }
        if cur == Some(c) {
            fl |= CURSOR;
        }
        let fg = if fg == dfg { -1 } else { fg };
        let bg = if bg == dbg { -1 } else { bg };
        let before = text.len();
        let ch = if cell.c == '\0' || cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c };
        text.push(ch);
        text.extend(marks(cell));
        let units = text[before..].encode_utf16().count();
        match runs.last_mut() {
            Some(r) if (r.1, r.2, r.3) == (fg, bg, fl) => r.0 += units,
            _ => runs.push((units, fg, bg, fl)),
        }
    }
    if runs.iter().all(|r| r.1 < 0 && r.2 < 0 && r.3 == 0) {
        return Value::String(text);
    }
    let mut out = vec![Value::String(text)];
    out.extend(runs.into_iter().map(|(n, fg, bg, fl)| json!([n, fg, bg, fl])));
    Value::Array(out)
}

/// Encodes a row as plain text without colors or combining marks.
fn plain<T>(term: &Term<T>, line: Line) -> Value {
    let row = &term.grid()[line];
    let mut text = String::new();
    for cell in (0..term.columns()).map(|c| &row[Column(c)]) {
        if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            text.push(if cell.c == '\0' || cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c });
        }
    }
    text.truncate(text.trim_end().len());
    Value::String(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{test::TermSize, Config};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term(cols: usize, rows: usize, input: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, input.as_bytes());
        t
    }

    fn theme() -> Theme {
        crate::themes::base("dark")
    }

    #[test]
    fn plain_and_styled_rows() {
        let t = term(20, 3, "hola\r\n\x1b[1;31mrojo\x1b[0m y ñ");
        let th = theme();
        assert_eq!(encode(&t, Line(0), &th, t.colors(), None), json!("hola"));
        let v = encode(&t, Line(1), &th, t.colors(), None);
        let arr = v.as_array().unwrap();
        assert_eq!(arr[0], json!("rojo y ñ"));
        assert_eq!(arr[1][0], json!(4));
        assert_eq!(arr[1][3], json!(BOLD));
        assert_ne!(arr[1][1], json!(-1));
        assert_eq!(arr[2], json!([4, -1, -1, 0]));
        assert_eq!(encode(&t, Line(2), &th, t.colors(), None), json!(""));
    }

    #[test]
    fn cursor_cell_is_marked() {
        let t = term(10, 2, "ab");
        let v = encode(&t, Line(0), &theme(), t.colors(), cursor(&t));
        assert_eq!(v, json!(["ab ", [2, -1, -1, 0], [1, -1, -1, CURSOR]]));
    }

    #[test]
    fn emoji_counts_utf16_units() {
        let t = term(10, 1, "\x1b[32m😀\x1b[0mx");
        let v = encode(&t, Line(0), &theme(), t.colors(), None);
        let arr = v.as_array().unwrap();
        assert_eq!(arr[0], json!("😀x"));
        assert_eq!(arr[1][0], json!(2));
    }

    #[test]
    fn a_screen_full_of_marks_fits_in_one_message() {
        // Hundreds of combining marks per cell: the full screen used to exceed 8 MiB, where the
        // relay and phone drop the connection.
        let cell = format!("a{}", "\u{301}".repeat(400));
        let input = cell.repeat(100 * 120);
        let t = term(100, 40, &input);
        let th = theme();
        assert_eq!(t.grid().history_size(), 80);
        let bytes = |rows: &[Value]| json!(rows).to_string().len();
        let set = screen_rows(&t, &th, (0..40).map(|r| (Line(r), None)));
        let history = history_rows(&t, &th, 1, 80);
        assert_eq!((set.len(), history.len()), (40, 80));
        assert!(bytes(&set) + bytes(&history) < 1 << 20);
        // Real combining diacritics and compound emojis arrive intact.
        let t = term(20, 1, "e\u{301} 👩\u{200d}\u{1f3fd} 🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}");
        let row = encode(&t, Line(0), &th, t.colors(), None);
        let text = row.as_str().unwrap_or_else(|| row[0].as_str().unwrap());
        assert!(text.contains("e\u{301}") && text.contains("\u{e006e}\u{e0067}\u{e007f}"), "{text:?}");
    }

    #[test]
    fn a_huge_screen_loses_its_colours_before_the_connection() {
        // Distinct foreground/background colors on every cell of a huge terminal.
        let (cols, rows) = (500, 500);
        let mut input = String::new();
        for i in 0..cols * rows * 2 {
            let (r, g, b) = (100 + i % 150, 100 + i / 150 % 150, 200);
            input += &format!("\x1b[38;2;{r};{g};{b};48;2;{g};{r};{b}mx");
        }
        let t = term(cols, rows, &input);
        let th = theme();
        let set = screen_rows(&t, &th, (0..rows as i32).map(|r| (Line(r), None)));
        assert_eq!(set.len(), rows);
        assert!(set[0][1].is_array());
        assert_eq!(set[rows - 1][1], json!("x".repeat(cols)));
        // History is paginated: newest rows first, then the rest.
        let first = history_rows(&t, &th, 1, FIRST_HISTORY);
        assert!(!first.is_empty() && first.len() < FIRST_HISTORY);
        assert!(!history_rows(&t, &th, first.len() + 1, rows).is_empty());
        let message = json!({ "hist": first, "set": set }).to_string();
        assert!(message.len() < 7 << 20, "{}", message.len());
    }

    #[test]
    fn shift_detection() {
        let b = 0;
        assert_eq!(shifted(&[1, 2, 3, 4, 5], &[1, 2, 3, 4, 5], b), 0);
        assert_eq!(shifted(&[1, 2, 3, 4, 5], &[3, 4, 5, 6, 7], b), 2);
        // Blank-only matches do not count as a scroll shift.
        assert_eq!(shifted(&[1, 0, 0, 0, 0], &[0, 0, 0, 0, 9], b), 0);
    }

    #[test]
    fn shifted_exceeding_history_resets_without_panicking() {
        let cfg = Config { scrolling_history: 1, ..Config::default() };
        let mut t = Term::new(cfg, &TermSize::new(20, 6), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, b"h0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6");
        assert_eq!(t.grid().history_size(), 1);
        let prev: Vec<u64> = (0..6).map(|r| row_hash(&t, Line(r), None)).collect();
        // Two new lines with scrollback capped at 1: screen shifts by 2 while `hist` stays at 1.
        p.advance(&mut t, b"\r\nl7\r\nl8");
        assert_eq!(t.grid().history_size(), 1);
        let now: Vec<u64> = (0..6).map(|r| row_hash(&t, Line(r), None)).collect();
        let k = shifted(&prev, &now, empty_hash());
        assert_eq!(k, 2);
        assert!(k > t.grid().history_size());
    }
}
