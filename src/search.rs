//! Búsqueda en el terminal: lo que se escribe en el buscador, tal cual (sin regex).
//!
//! Antes se usaba `RegexSearch` de alacritty con la consulta escapada, pero eso arrastra el motor
//! de regex entero y sus tablas Unicode (~570 KB del binario) para buscar texto literal. Se
//! mantiene lo que hacía:
//! - Sin mayúsculas en la consulta, no se distinguen; con alguna, sí.
//! - Una coincidencia puede cruzar una línea partida por el ancho (`WRAPLINE`), no un salto de
//!   línea de verdad.
//! - Un carácter ancho cuenta una vez y la coincidencia cubre sus dos celdas.
//! - Al buscar la siguiente o la anterior, se da la vuelta al historial.

use std::collections::VecDeque;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::Term;

pub use alacritty_terminal::term::search::Match;

/// La consulta, preparada para comparar.
pub struct Needle {
    chars: Vec<char>,
    /// Sin mayúsculas en la consulta: no se distinguen.
    fold: bool,
    /// Prefijo que se puede conservar si falla el carácter siguiente (KMP).
    fallback: Vec<usize>,
    /// Para saltar directamente entre candidatos en líneas ASCII del editor.
    ascii: Option<Box<[u8]>>,
}

impl Needle {
    /// `None` si la consulta está vacía.
    pub fn new(query: &str) -> Option<Needle> {
        let fold = !query.chars().any(char::is_uppercase);
        let chars: Vec<char> = query.chars().map(|c| if fold { lower(c) } else { c }).collect();
        if chars.is_empty() {
            return None;
        }
        let mut fallback = vec![0; chars.len()];
        let mut prefix = 0;
        for i in 1..chars.len() {
            while prefix > 0 && chars[i] != chars[prefix] {
                prefix = fallback[prefix - 1];
            }
            if chars[i] == chars[prefix] {
                prefix += 1;
            }
            fallback[i] = prefix;
        }
        // Acotar las comparaciones de sufijos: para consultas largas se mantiene KMP.
        let ascii = (query.len() <= 32 && query.is_ascii()).then(|| Box::from(query.as_bytes()));
        Some(Needle { chars, fold, fallback, ascii })
    }

    /// Pasa a `f` las coincidencias de una línea de texto (rangos de bytes, sin solaparse), hasta
    /// que devuelve `false`. Lo usa el buscador del visor de ficheros.
    pub fn each_in(&self, text: &str, f: &mut dyn FnMut(std::ops::Range<usize>) -> bool) -> bool {
        if let Some(q) = &self.ascii {
            // Una letra no ASCII puede pasar a ASCII al convertirla a minúscula (p. ej. İ).
            if !self.fold || text.is_ascii() {
                let bytes = text.as_bytes();
                let other = if self.fold { q[0].to_ascii_uppercase() } else { q[0] };
                let mut from = 0;
                while let Some(i) = memchr::memchr2(q[0], other, &bytes[from..]) {
                    let start = from + i;
                    let end = start + q.len();
                    let Some(candidate) = bytes.get(start..end) else { break };
                    if candidate == q.as_ref() || (self.fold && candidate.eq_ignore_ascii_case(q)) {
                        if !f(start..end) {
                            return false;
                        }
                        from = end;
                    } else {
                        from = start + 1;
                    }
                }
                return true;
            }
        }
        let mut starts: VecDeque<usize> = VecDeque::new();
        for (i, ch) in text.char_indices() {
            let c = if self.fold { lower(ch) } else { ch };
            while !starts.is_empty() && c != self.chars[starts.len()] {
                let keep = self.fallback[starts.len() - 1];
                starts.drain(..starts.len() - keep);
            }
            if c == self.chars[starts.len()] {
                starts.push_back(i);
                if starts.len() == self.chars.len() {
                    if !f(starts[0]..i + ch.len_utf8()) {
                        return false;
                    }
                    starts.clear();
                }
            }
        }
        true
    }
}

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Pasa a `f`, de arriba abajo, las coincidencias que tocan el tramo de `start` a `end`, hasta
/// que devuelve `false`.
pub fn each<T>(term: &Term<T>, needle: &Needle, start: Point, end: Point, f: &mut dyn FnMut(Match) -> bool) {
    let mut starts = VecDeque::new();
    let mut line = first_row(term, start.line);
    loop {
        let last = last_row(term, line);
        let go_on = line_matches(term, needle, line, last, &mut starts, &mut |m| {
            *m.start() <= end && (*m.end() < start || f(m))
        });
        if !go_on || last >= end.line || last >= term.bottommost_line() {
            return;
        }
        line = Line(last.0 + 1);
    }
}

/// Las coincidencias que tocan el tramo de `start` a `end`, de arriba abajo; como mucho `cap`.
pub fn within<T>(term: &Term<T>, needle: &Needle, start: Point, end: Point, cap: usize) -> Vec<Match> {
    let mut out = Vec::new();
    if cap > 0 {
        each(term, needle, start, end, &mut |m| {
            out.push(m);
            out.len() < cap
        });
    }
    out
}

/// La coincidencia siguiente (`Right`: la primera que empieza en `origin` o después) o la anterior
/// (`Left`: la última que empieza en `origin` o antes). Si no hay, da la vuelta al historial.
pub fn next<T>(term: &Term<T>, needle: &Needle, origin: Point, dir: Direction) -> Option<Match> {
    let grid = term.grid();
    let (top, bottom) = (grid.topmost_line(), grid.bottommost_line());
    let mut starts = VecDeque::new();
    let mut line = origin.line;
    let mut wrapped = false;
    loop {
        let first = first_row(term, line);
        let last = last_row(term, line);
        let mut found = None;
        line_matches(term, needle, first, last, &mut starts, &mut |m| {
            let eligible = wrapped
                || match dir {
                    Direction::Right => *m.start() >= origin,
                    Direction::Left => *m.start() <= origin,
                };
            if eligible {
                found = Some(m);
            }
            // Las coincidencias no se solapan y se forman de izquierda a derecha incluso al
            // retroceder: en ese caso interesa la última anterior al origen.
            match dir {
                Direction::Right => !eligible,
                Direction::Left => eligible,
            }
        });
        if found.is_some() || (wrapped && first <= origin.line && origin.line <= last) {
            return found;
        }
        line = match dir {
            Direction::Right if last < bottom => Line(last.0 + 1),
            Direction::Left if first > top => Line(first.0 - 1),
            Direction::Right => {
                wrapped = true;
                top
            },
            Direction::Left => {
                wrapped = true;
                bottom
            },
        };
    }
}

/// Primera fila de la línea lógica que contiene `line`.
fn first_row<T>(term: &Term<T>, mut line: Line) -> Line {
    let grid = term.grid();
    let last = grid.last_column();
    while line > grid.topmost_line() && grid[Line(line.0 - 1)][last].flags.contains(Flags::WRAPLINE) {
        line = Line(line.0 - 1);
    }
    line
}

/// Última fila de la línea lógica que contiene `line`.
fn last_row<T>(term: &Term<T>, mut line: Line) -> Line {
    let grid = term.grid();
    let last = grid.last_column();
    while line < grid.bottommost_line() && grid[line][last].flags.contains(Flags::WRAPLINE) {
        line = Line(line.0 + 1);
    }
    line
}

/// Recorre la rejilla directamente. Solo guarda las posiciones del prefijo que coincide, incluso
/// cuando la línea lógica ocupa todo el historial. Se detiene en cuanto lo pida el visitante.
fn line_matches<T>(
    term: &Term<T>,
    needle: &Needle,
    first: Line,
    last: Line,
    starts: &mut VecDeque<Point>,
    f: &mut dyn FnMut(Match) -> bool,
) -> bool {
    let cols = term.columns();
    starts.clear();
    for l in first.0..=last.0 {
        let row = &term.grid()[Line(l)];
        let mut col = 0;
        while col < cols {
            let start = Point::new(Line(l), Column(col));
            let cell = &row[Column(col)];
            col += 1;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if cell.flags.contains(Flags::WIDE_CHAR) && col < cols {
                col += 1;
            }
            let c = if needle.fold { lower(cell.c) } else { cell.c };
            while !starts.is_empty() && c != needle.chars[starts.len()] {
                let keep = needle.fallback[starts.len() - 1];
                starts.drain(..starts.len() - keep);
            }
            if c == needle.chars[starts.len()] {
                starts.push_back(start);
                if starts.len() == needle.chars.len() {
                    let end = Point::new(Line(l), Column(col - 1));
                    if !f(starts[0]..=end) {
                        return false;
                    }
                    starts.clear();
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{term_config, Dims};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};

    fn term(cols: usize, rows: usize, text: &str) -> Term<VoidListener> {
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, text.as_bytes());
        t
    }

    fn pt(line: i32, col: usize) -> Point {
        Point::new(Line(line), Column(col))
    }

    fn all(t: &Term<VoidListener>, q: &str) -> Vec<Match> {
        let start = pt(t.grid().topmost_line().0, 0);
        let end = Point::new(t.grid().bottommost_line(), t.grid().last_column());
        within(t, &Needle::new(q).unwrap(), start, end, usize::MAX)
    }

    #[test]
    fn literal_and_smart_case() {
        let t = term(20, 3, "Foo foo a.b a*b\r\nFOO");
        assert_eq!(all(&t, "foo"), [pt(0, 0)..=pt(0, 2), pt(0, 4)..=pt(0, 6), pt(1, 0)..=pt(1, 2)]);
        assert_eq!(all(&t, "Foo"), [pt(0, 0)..=pt(0, 2)]);
        // Los caracteres especiales de una regex son texto normal.
        assert_eq!(all(&t, "a.b"), [pt(0, 8)..=pt(0, 10)]);
        assert_eq!(all(&t, "a*b"), [pt(0, 12)..=pt(0, 14)]);
        assert!(Needle::new("").is_none());
        // Sin mayúsculas tampoco se distinguen fuera del ASCII.
        let t = term(20, 2, "CAMIÓN");
        assert_eq!(all(&t, "camión"), [pt(0, 0)..=pt(0, 5)]);
    }

    #[test]
    fn matches_in_plain_text() {
        let found = |q: &str, text: &str| {
            let mut v = Vec::new();
            Needle::new(q).unwrap().each_in(text, &mut |r| {
                v.push((r.start, r.end));
                true
            });
            v
        };
        assert_eq!(found("foo", "Foo foo FOO"), [(0, 3), (4, 7), (8, 11)]);
        assert_eq!(found("Foo", "Foo foo"), [(0, 3)]);
        assert_eq!(found("camión", "el CAMIÓN"), [(3, 10)]);
        assert_eq!(found("aa", "aaaa"), [(0, 2), (2, 4)]);
        assert_eq!(found("a漢a漢b", "za漢a漢a漢b"), [(5, 14)]);
    }

    #[test]
    fn short_search_agrees_with_kmp() {
        let texts =
            ["abaABABaBaBa: ÉΛİΣK", "aaaaaaabaaaBaabaaaaaaa", "A\taba\tA\tABA b\tBb aa aa", "İ k K K ab İİ i", ""];
        for q in ["a", "A", "aba", "aBa", "aaaa", "aab", "\t", " aa", "i", "k", "É", "a".repeat(33).as_str()] {
            let mut reference = Needle::new(q).unwrap();
            reference.ascii = None;
            let needle = Needle::new(q).unwrap();
            for text in texts {
                for cap in [1, 2, usize::MAX] {
                    let run = |n: &Needle| {
                        let mut hits = Vec::new();
                        let done = n.each_in(text, &mut |r| {
                            hits.push(r);
                            hits.len() < cap
                        });
                        (done, hits)
                    };
                    assert_eq!(run(&needle), run(&reference), "{q:?} in {text:?}");
                }
            }
        }
    }

    #[test]
    fn crosses_wrapped_lines_but_not_real_ones() {
        // 10 columnas: «abcdefghij» llena la fila y «klm» sigue en la siguiente (partida).
        let t = term(10, 4, "abcdefghijklm\r\nxyz\r\nabc");
        assert_eq!(all(&t, "ijk"), [pt(0, 8)..=pt(1, 0)]);
        // «m» y «x» van en líneas distintas de verdad.
        assert!(all(&t, "mx").is_empty());
        assert!(all(&t, "m x").is_empty());
    }

    #[test]
    fn wide_chars_count_once() {
        let t = term(10, 2, "a漢字b");
        assert_eq!(all(&t, "漢字"), [pt(0, 1)..=pt(0, 4)]);
        assert_eq!(all(&t, "字b"), [pt(0, 3)..=pt(0, 5)]);
    }

    #[test]
    fn no_overlaps() {
        let t = term(10, 2, "aaaa");
        assert_eq!(all(&t, "aa"), [pt(0, 0)..=pt(0, 1), pt(0, 2)..=pt(0, 3)]);
    }

    #[test]
    fn prefix_fallback_keeps_wide_character_positions() {
        let t = term(5, 4, "za漢a漢a漢b");
        // El primer prefijo no termina en «b». El siguiente se solapa con él y cruza de fila.
        let matches = all(&t, "a漢a漢b");
        assert_eq!(matches, [pt(0, 4)..=pt(2, 0)]);
    }

    #[test]
    fn next_and_previous_wrap_around() {
        let t = term(10, 4, "x\r\nfoo\r\nbar\r\nfoo");
        let n = Needle::new("foo").unwrap();
        let (a, b) = (pt(1, 0)..=pt(1, 2), pt(3, 0)..=pt(3, 2));
        // Desde abajo del todo hacia arriba: la última.
        assert_eq!(next(&t, &n, pt(3, 9), Direction::Left), Some(b.clone()));
        assert_eq!(next(&t, &n, pt(2, 9), Direction::Left), Some(a.clone()));
        assert_eq!(next(&t, &n, pt(0, 9), Direction::Left), Some(b.clone()));
        assert_eq!(next(&t, &n, pt(1, 1), Direction::Right), Some(b.clone()));
        assert_eq!(next(&t, &n, pt(3, 1), Direction::Right), Some(a.clone()));
        assert_eq!(next(&t, &n, pt(1, 0), Direction::Right), Some(a));
        assert_eq!(next(&t, &Needle::new("zzz").unwrap(), pt(1, 0), Direction::Right), None);
    }

    #[test]
    fn within_keeps_matches_that_touch_the_range() {
        let t = term(10, 4, "abcdefghijklm\r\nklm");
        let n = Needle::new("ijk").unwrap();
        // Solo la segunda fila: la coincidencia empieza en la de arriba, pero se ve.
        assert_eq!(within(&t, &n, pt(1, 0), pt(1, 9), 10), [pt(0, 8)..=pt(1, 0)]);
        assert_eq!(within(&t, &Needle::new("klm").unwrap(), pt(0, 0), pt(3, 9), 1).len(), 1);
    }
}
