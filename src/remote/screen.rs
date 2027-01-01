//! El terminal que se ve en el móvil: las filas de la rejilla como texto con tramos de estilo, y
//! solo lo que cambia de una vez a otra.
//!
//! Cada fila va como su texto o como `[texto, [largo, color, fondo, marcas]…]` (largo en
//! unidades UTF-16, que es como cuenta JavaScript; color y fondo en `0xRRGGBB` o `-1` si son los
//! del tema). El móvil guarda historial + pantalla: las últimas `rows` filas son la pantalla.
//! Cuando el texto sube, se dice cuántas filas (`scroll`) y se mandan las que han cambiado, con
//! índices desde la primera fila de la pantalla (negativos: las que acaban de pasar al historial).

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

/// Historial que se manda al abrir (el resto, al subir en el móvil).
const FIRST_HISTORY: usize = 300;
/// Lo que se manda cada vez que el móvil pide más historial.
pub const OLDER_PAGE: usize = 300;
/// Si el texto sube más que esto entre dos vistazos, se empieza de cero.
const MAX_SCROLL: usize = 400;
/// Lo que puede ocupar un mensaje, entre filas de la pantalla e historial. El relé y el móvil
/// cortan la conexión con los de más de 8 MiB, y al volver se mandaría otra vez lo mismo. Una
/// pantalla de 500 × 200 con un color en cada celda ocupa unos 3 MB.
const SCREEN_BYTES: usize = 4 << 20;
const HISTORY_BYTES: usize = 1 << 20;
/// Marcas que se mandan de cada celda (tildes sueltas, uniones de emojis). Las que se usan de
/// verdad no pasan de diez; un programa puede amontonar miles.
const MAX_MARKS: usize = 16;

const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const UNDERLINE: u8 = 4;
const DIM: u8 = 8;
const STRIKE: u8 = 16;
const CURSOR: u8 = 64;

/// Un panel que mira un móvil.
pub struct Mirror {
    pub pane: usize,
    pub shared: Arc<FairMutex<Shared>>,
    pub theme: Theme,
    /// El panel se ha ajustado al ancho del móvil.
    pub fit: bool,
    cols: usize,
    rows: usize,
    alt: bool,
    hist: usize,
    /// Resumen de cada fila de la pantalla tal y como la tiene el móvil.
    prev: Vec<u64>,
    seen: Option<Option<Instant>>,
}

impl Mirror {
    pub fn new(pane: usize, shared: Arc<FairMutex<Shared>>, theme: Theme, fit: bool) -> Mirror {
        Mirror { pane, shared, theme, fit, cols: 0, rows: 0, alt: false, hist: 0, prev: Vec::new(), seen: None }
    }

    /// Lo que hay que mandarle al móvil desde la última vez, o `None` si nada ha cambiado.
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
            // El historial ya está lleno: no crece aunque el texto suba. Se busca el desplazamiento
            // en el que la pantalla de antes encaja con la de ahora.
            k = shifted(&self.prev, &hashes, empty_hash());
        }
        if k > MAX_SCROLL || k > hist {
            return Some(self.reset(term, cols, rows, alt, hist, cursor, hashes));
        }
        let mut changed = Vec::new();
        // Las que acaban de pasar al historial (de la más antigua a la más reciente).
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

    /// Las filas de encima de las `have` que ya tiene el móvil (de la más antigua a la más nueva).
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

/// Las filas que han cambiado, con su índice. Si juntas ocupan demasiado, las últimas van sin
/// colores ni marcas.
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

/// Las filas `from..=to` del historial (1 es la última), de la más antigua a la más nueva. Si
/// ocupan demasiado van menos, pero siempre alguna: el móvil pide el resto al seguir subiendo.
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

/// Lo que ocupa una fila en el mensaje, más o menos.
fn size(row: &Value) -> usize {
    let text = |v: &Value| v.as_str().map_or(0, str::len) + 8;
    row.as_array().map_or_else(|| text(row), |parts| text(&parts[0]) + (parts.len() - 1) * 28)
}

/// Dónde está el cursor (fila, columna) si se ve.
fn cursor<T>(term: &Term<T>) -> Option<(usize, usize)> {
    if !term.mode().contains(TermMode::SHOW_CURSOR) {
        return None;
    }
    let p = term.grid().cursor.point;
    (p.line.0 >= 0).then_some((p.line.0 as usize, p.column.0))
}

/// El desplazamiento `k` (1..filas) con el que las filas de antes, subidas `k`, coinciden con
/// las de ahora; 0 si no hay ninguno claro. Hacen falta al menos tres filas con algo escrito.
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

/// Resumen de una fila (texto, colores sin resolver y marcas), para saber si ha cambiado. Una
/// fila en blanco da lo mismo que `empty_hash`, que es como la tiene el móvil al añadirla.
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

/// Las marcas que acompañan al carácter de la celda.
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

/// Una fila para el móvil.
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

/// Una fila sin colores ni marcas.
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
        // Cada celda lleva cientos de tildes sueltas: la pantalla entera pasaba de 8 MiB, que es
        // donde el relé y el móvil cortan.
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
        // Los emojis compuestos y las tildes de verdad llegan enteros.
        let t = term(20, 1, "e\u{301} 👩\u{200d}\u{1f3fd} 🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}");
        let row = encode(&t, Line(0), &th, t.colors(), None);
        let text = row.as_str().unwrap_or_else(|| row[0].as_str().unwrap());
        assert!(text.contains("e\u{301}") && text.contains("\u{e006e}\u{e0067}\u{e007f}"), "{text:?}");
    }

    #[test]
    fn a_huge_screen_loses_its_colours_before_the_connection() {
        // Un color distinto en cada celda de un terminal enorme.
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
        // El historial va por partes: las más nuevas primero y luego el resto.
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
        // Solo filas en blanco no cuentan como desplazamiento.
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
        // Dos líneas nuevas con historial limitado a 1: la pantalla sube 2 filas pero `hist` sigue en 1.
        p.advance(&mut t, b"\r\nl7\r\nl8");
        assert_eq!(t.grid().history_size(), 1);
        let now: Vec<u64> = (0..6).map(|r| row_hash(&t, Line(r), None)).collect();
        let k = shifted(&prev, &now, empty_hash());
        assert_eq!(k, 2);
        assert!(k > t.grid().history_size());
    }
}
