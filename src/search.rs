//! Search in the terminal, the file viewer, and the project's files.
//!
//! The text is matched as typed, walking the grid directly. Whole words and regular expressions
//! (optional) go through the `regex` crate, which tree-sitter already brings in and whose time is
//! linear in the text, whatever the pattern.
//! - Smart case: case-insensitive when the query has no uppercase letters, case-sensitive otherwise.
//! - Matches may cross soft-wrapped lines (`WRAPLINE`), but not real line breaks.
//! - Wide characters count once and the match spans both of their cells.
//! - Searching next/previous wraps around the scrollback history.

use std::collections::VecDeque;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::Term;
use regex::{Regex, RegexBuilder};

pub use alacritty_terminal::term::search::Match;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// Match the case even if the query has no uppercase letters.
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// Prepared search query ready for matching.
pub struct Needle {
    /// Whole words or a regular expression. The other fields are not used then.
    pattern: Option<Regex>,
    chars: Vec<char>,
    /// No uppercase letters in query: match case-insensitively.
    fold: bool,
    /// Longest prefix length to retain on a mismatch (KMP failure table).
    fallback: Vec<usize>,
    /// Fast path for jumping between candidates on ASCII editor lines.
    ascii: Option<Box<[u8]>>,
}

impl Needle {
    /// Returns `None` if the query is empty.
    #[cfg(test)]
    pub fn new(query: &str) -> Option<Needle> {
        Needle::with(query, SearchOptions::default())
    }

    /// Also returns `None` if the regular expression is not valid (or not yet: it is being typed).
    pub fn with(query: &str, opts: SearchOptions) -> Option<Needle> {
        if query.is_empty() {
            return None;
        }
        if opts.word || opts.regex {
            let pattern = Some(pattern(query, opts)?);
            return Some(Needle { pattern, chars: Vec::new(), fold: false, fallback: Vec::new(), ascii: None });
        }
        let fold = !opts.case && !query.chars().any(char::is_uppercase);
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
        // Bound suffix comparisons: use KMP for longer queries.
        let ascii = (query.len() <= 32 && query.is_ascii()).then(|| Box::from(query.as_bytes()));
        Some(Needle { pattern: None, chars, fold, fallback, ascii })
    }

    /// Passes non-overlapping byte-range matches in a line of text to `f` until it returns `false`.
    /// Used by the file viewer and the project search.
    pub fn each_in(&self, text: &str, f: &mut dyn FnMut(std::ops::Range<usize>) -> bool) -> bool {
        if let Some(re) = &self.pattern {
            // `a*` also matches nothing, everywhere.
            return re.find_iter(text).filter(|m| !m.is_empty()).all(|m| f(m.range()));
        }
        if let Some(q) = &self.ascii {
            // A non-ASCII letter can fold to ASCII when lowercased (e.g. İ).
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

fn pattern(query: &str, opts: SearchOptions) -> Option<Regex> {
    let build = |pattern: &str, fold: bool| {
        RegexBuilder::new(pattern).case_insensitive(fold).size_limit(1 << 20).dfa_size_limit(1 << 20).build().ok()
    };
    let mut source = if opts.regex { query.to_string() } else { regex::escape(query) };
    // `\S` or `\W` are not uppercase letters of the text.
    let mut escaped = false;
    let upper = query.chars().any(|c| {
        let skip = std::mem::take(&mut escaped);
        escaped = opts.regex && c == '\\' && !skip;
        !skip && c.is_uppercase()
    });
    if opts.word {
        // On its own it must be valid: `a)(b` would be inside the group.
        build(&source, false)?;
        source = format!(r"\b{{start-half}}(?:{source})\b{{end-half}}");
    }
    build(&source, !opts.case && !upper)
}

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Passes matches touching the range from `start` to `end`, top to bottom, to `f` until it returns
/// `false`.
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

/// Returns up to `cap` matches touching the range from `start` to `end`, top to bottom.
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

/// Returns the next match (`Right`: first starting at or after `origin`) or previous match
/// (`Left`: last starting at or before `origin`), wrapping around the scrollback if needed.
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
            // Matches are non-overlapping and scanned left-to-right even when searching backward:
            // in that case we want the last match at or before the origin.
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

/// First row of the logical line containing `line`.
fn first_row<T>(term: &Term<T>, mut line: Line) -> Line {
    let grid = term.grid();
    let last = grid.last_column();
    while line > grid.topmost_line() && grid[Line(line.0 - 1)][last].flags.contains(Flags::WRAPLINE) {
        line = Line(line.0 - 1);
    }
    line
}

/// Last row of the logical line containing `line`.
fn last_row<T>(term: &Term<T>, mut line: Line) -> Line {
    let grid = term.grid();
    let last = grid.last_column();
    while line < grid.bottommost_line() && grid[line][last].flags.contains(Flags::WRAPLINE) {
        line = Line(line.0 + 1);
    }
    line
}

/// Walks the grid directly, storing only the positions of the matched prefix even when a logical
/// line spans the entire scrollback. Stops as soon as the visitor returns `false`.
fn line_matches<T>(
    term: &Term<T>,
    needle: &Needle,
    first: Line,
    last: Line,
    starts: &mut VecDeque<Point>,
    f: &mut dyn FnMut(Match) -> bool,
) -> bool {
    let cols = term.columns();
    if let Some(re) = &needle.pattern {
        return pattern_matches(term, re, first, last, f);
    }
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

/// Like `line_matches` for a pattern, which needs the text of the whole logical line.
fn pattern_matches<T>(term: &Term<T>, re: &Regex, first: Line, last: Line, f: &mut dyn FnMut(Match) -> bool) -> bool {
    let mut text = String::new();
    // For each character, where it starts in `text` and the cells it takes.
    let mut cells: Vec<(usize, Point, Point)> = Vec::new();
    for l in first.0..=last.0 {
        let row = &term.grid()[Line(l)];
        for col in 0..term.columns() {
            let cell = &row[Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR) && col + 1 < term.columns();
            let start = Point::new(Line(l), Column(col));
            cells.push((text.len(), start, Point::new(Line(l), Column(col + usize::from(wide)))));
            text.push(cell.c);
        }
    }
    // `$` is the end of what is written, not of the row.
    let text = text.trim_end_matches(' ');
    re.find_iter(text).filter(|m| !m.is_empty()).all(|m| {
        let a = cells.partition_point(|c| c.0 < m.start());
        let b = cells.partition_point(|c| c.0 < m.end()) - 1;
        f(cells[a].1..=cells[b].2)
    })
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
        all_with(t, q, SearchOptions::default())
    }

    fn all_with(t: &Term<VoidListener>, q: &str, opts: SearchOptions) -> Vec<Match> {
        let start = pt(t.grid().topmost_line().0, 0);
        let end = Point::new(t.grid().bottommost_line(), t.grid().last_column());
        within(t, &Needle::with(q, opts).unwrap(), start, end, usize::MAX)
    }

    const WORD: SearchOptions = SearchOptions { case: false, word: true, regex: false };
    const REGEX: SearchOptions = SearchOptions { case: false, word: false, regex: true };

    #[test]
    fn whole_words_and_case() {
        let t = term(40, 2, "cat scatter CAT --all x--all ab-ab-ab");
        assert_eq!(all_with(&t, "cat", WORD), [pt(0, 0)..=pt(0, 2), pt(0, 12)..=pt(0, 14)]);
        assert_eq!(all_with(&t, "cat", SearchOptions { case: true, ..WORD }), [pt(0, 0)..=pt(0, 2)]);
        assert_eq!(all_with(&t, "Cat", WORD), []);
        // The query may start or end with a symbol, and is still literal.
        assert_eq!(all_with(&t, "--all", WORD), [pt(0, 16)..=pt(0, 20)]);
        assert_eq!(all_with(&t, "b-ab", WORD), []);
        assert_eq!(all_with(&t, "a.", WORD), []);
        let case = SearchOptions { case: true, ..Default::default() };
        assert_eq!(all_with(&t, "cat", case), [pt(0, 0)..=pt(0, 2), pt(0, 5)..=pt(0, 7)]);
    }

    #[test]
    fn regular_expressions() {
        let t = term(10, 4, "err 404 漢字 5\r\nfin 2000  ");
        // Across the soft-wrapped line, and with wide characters.
        assert_eq!(all_with(&t, r"\d{3,}", REGEX), [pt(0, 4)..=pt(0, 6), pt(2, 4)..=pt(2, 7)]);
        assert_eq!(all_with(&t, "漢.", REGEX), [pt(0, 8)..=pt(1, 1)]);
        // `$` ignores the blank cells, and `^` only matches where the line really starts.
        assert_eq!(all_with(&t, r"\d+$", REGEX), [pt(1, 3)..=pt(1, 3), pt(2, 4)..=pt(2, 7)]);
        assert_eq!(all_with(&t, r"^\w", REGEX), [pt(0, 0)..=pt(0, 0), pt(2, 0)..=pt(2, 0)]);
        // `\S` does not count as an uppercase letter.
        assert_eq!(all_with(&t, r"E\S+", REGEX), []);
        assert_eq!(all_with(&term(5, 1, "Fin"), r"f\S+", REGEX), [pt(0, 0)..=pt(0, 2)]);
        // It matches nothing in many places: those are not results.
        assert_eq!(all_with(&t, "z*", REGEX), []);
        for bad in ["(", "[a", "a)(b", "*", r"\", "(a{1000}){1000}"] {
            assert!(Needle::with(bad, REGEX).is_none(), "{bad}");
            assert!(Needle::with(bad, SearchOptions { word: true, ..REGEX }).is_none(), "{bad}");
        }
    }

    #[test]
    fn literal_and_smart_case() {
        let t = term(20, 3, "Foo foo a.b a*b\r\nFOO");
        assert_eq!(all(&t, "foo"), [pt(0, 0)..=pt(0, 2), pt(0, 4)..=pt(0, 6), pt(1, 0)..=pt(1, 2)]);
        assert_eq!(all(&t, "Foo"), [pt(0, 0)..=pt(0, 2)]);
        // Regex metacharacters are matched literally.
        assert_eq!(all(&t, "a.b"), [pt(0, 8)..=pt(0, 10)]);
        assert_eq!(all(&t, "a*b"), [pt(0, 12)..=pt(0, 14)]);
        assert!(Needle::new("").is_none());
        // Case-insensitive matching also works for non-ASCII characters.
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
        // 10 columns: "abcdefghij" fills the row and "klm" continues on the next (wrapped).
        let t = term(10, 4, "abcdefghijklm\r\nxyz\r\nabc");
        assert_eq!(all(&t, "ijk"), [pt(0, 8)..=pt(1, 0)]);
        // "m" and "x" are separated by a real line break.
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
        // The first prefix does not end in "b". The next overlaps with it and wraps across rows.
        let matches = all(&t, "a漢a漢b");
        assert_eq!(matches, [pt(0, 4)..=pt(2, 0)]);
    }

    #[test]
    fn next_and_previous_wrap_around() {
        let t = term(10, 4, "x\r\nfoo\r\nbar\r\nfoo");
        let n = Needle::new("foo").unwrap();
        let (a, b) = (pt(1, 0)..=pt(1, 2), pt(3, 0)..=pt(3, 2));
        // From the very bottom going backward: finds the last match.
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
        // Second row only: the match starts on the row above, yet overlaps the range.
        assert_eq!(within(&t, &n, pt(1, 0), pt(1, 9), 10), [pt(0, 8)..=pt(1, 0)]);
        assert_eq!(within(&t, &Needle::new("klm").unwrap(), pt(0, 0), pt(3, 9), 1).len(), 1);
    }
}
