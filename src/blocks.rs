//! Command blocks (derived from grid marks) and link detection.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::Term;

use crate::scanner::{parse_mark, MARK_SCHEME};

/// Id of the block whose mark is on this row (if it is a prompt/command row).
pub fn row_mark<T>(term: &Term<T>, line: Line) -> Option<u64> {
    let row = &term.grid()[line];
    for col in 0..term.columns() {
        let cell = &row[Column(col)];
        if cell.extra.is_none() {
            continue;
        }
        if let Some(link) = cell.hyperlink() {
            if let Some((id, _)) = parse_mark(link.uri()) {
                return Some(id);
            }
        }
    }
    None
}

/// Searches upward (from `line`, excluding it) for the block it belongs to. This is the full
/// scan: the app uses `mark_above_cached`, which returns the same result without rescanning everything.
#[cfg(test)]
pub fn mark_above<T>(term: &Term<T>, line: i32, limit: usize) -> Option<u64> {
    let top = term.topmost_line().0;
    let mut l = line - 1;
    let mut n = 0;
    while l >= top && n < limit {
        if let Some(id) = row_mark(term, Line(l)) {
            return Some(id);
        }
        l -= 1;
        n += 1;
    }
    None
}

/// What is known about marks since the last frame, so `mark_above_cached` does not rescan
/// history on every frame: no row below line `below` carries a mark.
///
/// This remains true as long as no new marks are written (watched by `MarkWatch` on the reader
/// thread) and the size does not change: unmarked output only pushes rows upward or clears them,
/// so rows remaining below `below` are either rows that were already below or new unmarked rows.
/// Without this, with long output (or an agent running for hours in the pane) every frame would
/// scan thousands of rows with the terminal locked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AboveHint {
    cols: usize,
    rows: usize,
    below: i32,
}

pub type HintCell = std::cell::Cell<Option<AboveHint>>;

/// Will the next written output carry a mark? Shown by the cursor template (and the saved
/// cursor's template, which `ESC 8` can restore); on the alternate screen the main screen's
/// marks are not visible, so it counts as yes.
fn marks_pending<T>(term: &Term<T>) -> bool {
    use alacritty_terminal::term::cell::Cell;
    use alacritty_terminal::term::TermMode;
    let marked = |c: &Cell| c.extra.is_some() && c.hyperlink().is_some_and(|l| l.uri().starts_with(MARK_SCHEME));
    let grid = term.grid();
    term.mode().contains(TermMode::ALT_SCREEN) || marked(&grid.cursor.template) || marked(&grid.saved_cursor.template)
}

/// Like `mark_above`, but starting where `hint` says marks may exist, and keeping it up to
/// date. `clear_below`: from `line` to the end of the grid there are no marked rows (known by
/// a caller that just scanned the unscrolled screen and saw none).
pub fn mark_above_cached<T>(
    term: &Term<T>,
    line: i32,
    limit: usize,
    hint: &HintCell,
    clear_below: bool,
) -> Option<u64> {
    let (cols, rows) = (term.columns(), term.screen_lines());
    let first = line - 1;
    let known = hint.get().filter(|h| h.cols == cols && h.rows == rows).map(|h| h.below);
    // First row no longer checked: the topmost one, or `limit` rows above `line`.
    let stop = term.topmost_line().0.max(line.saturating_sub(limit.min(i32::MAX as usize) as i32));
    let mut l = known.map_or(first, |k| k.min(first));
    let mut found = None;
    while l >= stop {
        if let Some(id) = row_mark(term, Line(l)) {
            found = Some(id);
            break;
        }
        l -= 1;
    }
    // Rows from `l` (exclusive) down to where we started carry no mark.
    let below = match known {
        Some(k) if k <= first => Some(l),
        Some(k) => Some(k),
        None if clear_below && !marks_pending(term) => Some(l),
        None => None,
    };
    hint.set(below.map(|below| AboveHint { cols, rows, below }));
    found
}

/// Watches, from the reader thread, whether incoming terminal output may write marks: if so,
/// what `AboveHint` knew is no longer valid.
#[derive(Default)]
pub struct MarkWatch {
    dirty: bool,
}

impl MarkWatch {
    /// After applying output to the terminal. `marked`: incoming data opened some mark
    /// (`Scanner::take_marked`); `buffered`: the parser still holds unapplied data (synchronized
    /// update), so those marks may be written later.
    pub fn output<T>(&mut self, term: &Term<T>, hint: &HintCell, marked: bool, buffered: bool) {
        self.dirty |= marked;
        if self.dirty || marks_pending(term) {
            hint.set(None);
        }
        if !buffered {
            self.dirty = false;
        }
    }
}

/// Extent of a block in grid lines (negative = history).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub id: u64,
    /// First row of the prompt.
    pub start: i32,
    /// Last row of the prompt + command.
    pub cmd_end: i32,
    /// Last row of the output.
    pub end: i32,
}

/// Scans all history and returns blocks in order.
pub fn spans<T>(term: &Term<T>) -> Vec<Span> {
    let top = term.topmost_line().0;
    let bottom = term.bottommost_line().0;
    let cursor = term.grid().cursor.point.line.0;
    let mut out: Vec<Span> = Vec::new();
    for l in top..=bottom {
        match row_mark(term, Line(l)) {
            Some(id) => match out.last_mut() {
                Some(last) if last.id == id => {
                    last.cmd_end = l;
                    last.end = l;
                },
                _ => out.push(Span { id, start: l, cmd_end: l, end: l }),
            },
            None => {
                if let Some(last) = out.last_mut() {
                    if l <= cursor {
                        last.end = l;
                    }
                }
            },
        }
    }
    out
}

/// Same as `spans(term).into_iter().rev()`, but stops once the caller has enough commands.
/// Does not allocate or scan all history just to inspect the last three.
pub fn recent_spans<T>(term: &Term<T>) -> impl Iterator<Item = Span> + '_ {
    let rows = term.topmost_line().0..=term.bottommost_line().0;
    let mut marks = rows.rev().filter_map(|line| row_mark(term, Line(line)).map(|id| (line, id))).peekable();
    let mut end = term.grid().cursor.point.line.0;
    std::iter::from_fn(move || {
        let (cmd_end, id) = marks.next()?;
        let mut start = cmd_end;
        // Multi-line prompts may have unmarked rows in between.
        while let Some((line, _)) = marks.next_if(|&(_, other)| id == other) {
            start = line;
        }
        let span = Span { id, start, cmd_end, end: end.max(cmd_end) };
        end = end.min(start.saturating_sub(1));
        Some(span)
    })
}

/// Text of a range of rows, without trailing spaces or blank lines.
pub fn rows_text<T>(term: &Term<T>, from: i32, to: i32) -> String {
    if to < from {
        return String::new();
    }
    let s = term.bounds_to_string(Point::new(Line(from), Column(0)), Point::new(Line(to), term.last_column()));
    let trimmed: Vec<&str> = s.lines().map(|l| l.trim_end()).collect();
    let mut end = trimmed.len();
    while end > 0 && trimmed[end - 1].is_empty() {
        end -= 1;
    }
    let mut start = 0;
    while start < end && trimmed[start].is_empty() {
        start += 1;
    }
    trimmed[start..end].join("\n")
}

pub fn span_output<T>(term: &Term<T>, s: &Span) -> String {
    rows_text(term, s.cmd_end + 1, s.end)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkHit {
    pub line: i32,
    pub start: usize,
    pub end: usize,
    pub uri: String,
}

/// Link under a point: OSC 8 hyperlink or URL in plain text.
pub fn link_at<T>(term: &Term<T>, p: Point) -> Option<LinkHit> {
    let cols = term.columns();
    let row = &term.grid()[p.line];
    if let Some(link) = row[p.column].hyperlink() {
        if link.uri().starts_with(MARK_SCHEME) {
            // Internal block mark: not a link.
        } else {
            let same = |c: usize| row[Column(c)].hyperlink().as_ref() == Some(&link);
            let mut start = p.column.0;
            while start > 0 && same(start - 1) {
                start -= 1;
            }
            let mut end = p.column.0;
            while end + 1 < cols && same(end + 1) {
                end += 1;
            }
            return Some(LinkHit { line: p.line.0, start, end, uri: link.uri().to_string() });
        }
    }

    // Plain-text URL.
    let is_delim = |c: char| c.is_whitespace() || "\"'<>`|{}[]()".contains(c) || c == '\0';
    let col = p.column.0;
    if is_delim(row[Column(col)].c) {
        return None;
    }
    let mut start = col;
    while start > 0 && !is_delim(row[Column(start - 1)].c) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < cols && !is_delim(row[Column(end + 1)].c) {
        end += 1;
    }
    let mut token: String = (start..=end).map(|c| row[Column(c)].c).collect();
    while token.ends_with(['.', ',', ';', ':', '!', '?']) {
        token.pop();
        end -= 1;
    }
    let uri = if token.starts_with("http://") || token.starts_with("https://") || token.starts_with("file://") {
        token
    } else if token.starts_with("www.") && token.len() > 4 {
        format!("https://{token}")
    } else {
        return None;
    };
    if col > end {
        return None;
    }
    Some(LinkHit { line: p.line.0, start, end, uri })
}

#[cfg(test)]
mod hint_tests {
    use super::*;
    use crate::pane::{term_config, trim_top_blank_rows, Dims};
    use crate::scanner::Scanner;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Scroll;
    use alacritty_terminal::vte::ansi::{ClearMode, CursorShape, Handler, Processor, StdSyncHandler};

    /// `mark_above_cached` always matches the full scan regardless of what happens between
    /// frames: prompts, output, saved cursor, alternate screen, clears, synchronized updates,
    /// foreign links using our scheme, resizes…
    #[test]
    fn cached_mark_above_matches_full_scan() {
        compare_cached_marks(8);
    }

    #[test]
    #[ignore = "400 rondas de estrés de la caché de bloques"]
    fn stress_cached_marks() {
        compare_cached_marks(400);
    }

    fn compare_cached_marks(rounds: usize) {
        let mut seed = 0x2545f4914f6cdd1du64;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let (mut hits, mut misses) = (0, 0);
        for round in 0..rounds {
            let mut dims = Dims { cols: 10 + rnd(20), rows: 3 + rnd(7) };
            let mut term = Term::new(term_config(8 + rnd(60), CursorShape::Block, false), &dims, VoidListener);
            let mut parser: Processor<StdSyncHandler> = Processor::new();
            let mut scanner = Scanner::new();
            let mut watch = MarkWatch::default();
            let hint = HintCell::default();
            let limit = 4 + rnd(50);
            for step in 0..300 {
                // A PTY chunk sometimes carries several sequences in a row.
                let mut chunk: Vec<u8> = Vec::new();
                for _ in 0..[1, 1, 2, 3][rnd(4)] {
                    let piece: Vec<u8> = match rnd(34) {
                        0..=7 => (0..rnd(4) + 1).flat_map(|i| format!("salida {step} {i}\r\n").into_bytes()).collect(),
                        8 => "una línea larga que no cabe en el ancho del panel y se parte en varias\r\n".into(),
                        9 | 10 => b"\x1b]133;A\x07p$ ".to_vec(),
                        11 => b"ls -la".to_vec(),
                        12 | 13 => b"\x1b]133;C;cmd=ls\x07\r\n".to_vec(),
                        14 => b"\x1b]133;D;0\x07".to_vec(),
                        15 | 16 => {
                            b"\x1b]133;A\x07$ ls\x1b]133;C;cmd=ls\x07\r\nuno\r\ndos\r\n\x1b]133;D;1\x07".to_vec()
                        },
                        17 => b"\x1b]133;A\x07\x1b]7717;chip=git\x07 main \x1b]7717;chip=\x07\r\n$ ".to_vec(),
                        18 => b"\x1b7".to_vec(),
                        19 => b"\x1b8".to_vec(),
                        20 => b"\x1b[s".to_vec(),
                        21 => b"\x1b[u".to_vec(),
                        22 => b"\x1b[?1049h\x1b[Halt".to_vec(),
                        23 => b"\x1b[?1049l".to_vec(),
                        24 => b"\x1b[2J".to_vec(),
                        25 => b"\x1b[3J".to_vec(),
                        26 => b"\x1b[H".to_vec(),
                        27 => b"\x1bM\x1bM".to_vec(),
                        28 => b"\x1b[2L".to_vec(),
                        29 => b"\x1b[3A\x1b[2Ktapado\x1b[2M".to_vec(),
                        30 => b"\x1b[?2026h".to_vec(),
                        31 => b"\x1b[?2026l".to_vec(),
                        32 => b"\x1b]8;;midterm:77\x07falso".to_vec(),
                        _ => {
                            if rnd(4) == 0 {
                                b"\x1bc".to_vec()
                            } else {
                                b"\x1b]8;;\x07".to_vec()
                            }
                        },
                    };
                    chunk.extend_from_slice(&piece);
                }
                // Reader thread.
                let (mut out, mut events) = (Vec::new(), Vec::new());
                scanner.feed(&chunk, &mut out, &mut events);
                parser.advance(&mut term, &out);
                let buffered = parser.sync_timeout().sync_timeout().is_some();
                watch.output(&term, &hint, scanner.take_marked(), buffered);
                if buffered && rnd(8) == 0 {
                    parser.stop_sync(&mut term);
                    watch.output(&term, &hint, false, false);
                }
                if rnd(10) == 0 {
                    trim_top_blank_rows(&mut term);
                }
                // Main thread: resize, scroll, clear.
                match rnd(40) {
                    0 | 1 => {
                        dims = Dims { cols: 10 + rnd(20), rows: 3 + rnd(7) };
                        term.resize(dims);
                        hint.set(None);
                    },
                    2..=5 => term.scroll_display(Scroll::Delta(rnd(15) as i32 - 5)),
                    6 => term.scroll_display(Scroll::Bottom),
                    7 => term.grid_mut().clear_history(),
                    8 => {
                        term.clear_screen(ClearMode::All);
                        term.grid_mut().clear_history();
                    },
                    _ => {},
                }
                let alt = term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN);
                let offset = term.grid().display_offset() as i32;
                // A frame (`draw_pane`).
                if !alt && rnd(3) != 0 {
                    let rows = term.screen_lines() as i32;
                    let clear_below = offset == 0 && (0..rows).all(|r| row_mark(&term, Line(r - offset)).is_none());
                    let want = mark_above(&term, -offset, limit);
                    let got = mark_above_cached(&term, -offset, limit, &hint, clear_below);
                    assert_eq!(got, want, "frame: ronda {round}, paso {step}, pista {:?}", hint.get());
                    if want.is_some() {
                        hits += 1;
                    } else {
                        misses += 1;
                    }
                }
                // Also the MCP reader, with cursor jumps and multi-line commands.
                if step % 10 == 0 {
                    let recent: Vec<_> = recent_spans(&term).collect();
                    let all: Vec<_> = spans(&term).into_iter().rev().collect();
                    assert_eq!(recent, all, "bloques: ronda {round}, paso {step}");
                }
                // Mouse over an arbitrary row.
                if rnd(4) == 0 {
                    let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
                    let line = top + rnd((bottom - top + 1) as usize) as i32;
                    let lim = 1 + rnd(60);
                    let want = mark_above(&term, line, lim);
                    let got = mark_above_cached(&term, line, lim, &hint, false);
                    assert_eq!(got, want, "ratón: ronda {round}, paso {step}, línea {line}, pista {:?}", hint.get());
                }
            }
        }
        // Ensure the test exercises both cases: with a mark above and without one.
        assert!(hits > rounds * 2 && misses > rounds * 2, "{hits} con marca, {misses} sin marca");
    }

    /// `ESC 8` can restore a mark saved on the cursor with `ESC 7` inside a prompt and write
    /// with it without any new hyperlink passing through: while the saved cursor carries a
    /// mark, nothing is assumed known.
    #[test]
    fn restored_cursor_brings_the_mark_back() {
        let dims = Dims { cols: 40, rows: 5 };
        let mut term = Term::new(term_config(1000, CursorShape::Block, false), &dims, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut scanner = Scanner::new();
        let mut watch = MarkWatch::default();
        let hint = HintCell::default();
        let mut feed = |term: &mut Term<VoidListener>, bytes: &[u8]| {
            let (mut out, mut events) = (Vec::new(), Vec::new());
            scanner.feed(bytes, &mut out, &mut events);
            parser.advance(term, &out);
            watch.output(term, &hint, scanner.take_marked(), false);
        };
        let lines = "uno\r\ndos\r\ntres\r\ncuatro\r\ncinco\r\nseis\r\n";
        // Block 1 saves the cursor with its mark; then all of block 2 passes through.
        feed(&mut term, b"\x1b]133;A\x07$ a\x1b7\x1b]133;C;cmd=a\x07\r\n");
        feed(&mut term, format!("{lines}\x1b]133;A\x07$ b\x1b]133;C;cmd=b\x07\r\n{lines}{lines}{lines}").as_bytes());
        assert_eq!(mark_above_cached(&term, 0, 5000, &hint, true), Some(2));
        // Restores, writes (with block 1's mark), and closes, all in the same chunk.
        feed(&mut term, format!("\x1b8\x1b[5;1Hmarcada\x1b]8;;\x07\r\n{lines}").as_bytes());
        assert_eq!(mark_above(&term, 0, 5000), Some(1));
        assert_eq!(mark_above_cached(&term, 0, 5000, &hint, true), Some(1));
    }

    /// With long output and no new marks, each frame only inspects the new rows.
    #[test]
    fn hint_skips_the_history_already_seen() {
        let dims = Dims { cols: 40, rows: 6 };
        let mut term = Term::new(term_config(10_000, CursorShape::Block, false), &dims, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut scanner = Scanner::new();
        let mut watch = MarkWatch::default();
        let hint = HintCell::default();
        let mut feed = |term: &mut Term<VoidListener>, bytes: &[u8]| {
            let (mut out, mut events) = (Vec::new(), Vec::new());
            scanner.feed(bytes, &mut out, &mut events);
            parser.advance(term, &out);
            watch.output(term, &hint, scanner.take_marked(), false);
        };
        feed(&mut term, b"\x1b]133;A\x07$ seq\x1b]133;C;cmd=seq\x07\r\n");
        for i in 0..3000 {
            feed(&mut term, format!("{i}\r\n").as_bytes());
        }
        assert_eq!(mark_above_cached(&term, 0, 5000, &hint, true), Some(1));
        let at = hint.get().unwrap().below;
        assert_eq!(row_mark(&term, Line(at)), Some(1));
        // Ten more lines: the mark is searched from where it was, not from the bottom.
        for i in 0..10 {
            feed(&mut term, format!("más {i}\r\n").as_bytes());
        }
        assert_eq!(hint.get().unwrap().below, at);
        assert_eq!(mark_above_cached(&term, 0, 5000, &hint, true), Some(1));
        assert_eq!(hint.get().unwrap().below, at - 10);
        // A new prompt: what was known is no longer valid.
        feed(&mut term, b"\x1b]133;A\x07$ ");
        assert_eq!(hint.get(), None);
    }
}
