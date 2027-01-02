//! Stream mode: finds secrets in text (API keys, tokens, passwords, `.env` values, or private
//! keys) so they can be masked when rendering.
//!
//! Works with character indices rather than byte offsets: the terminal grid stores one character
//! per cell. No regexes: a single pass over the line with manual checks, so rendering each frame
//! in stream mode still takes microseconds.
//!
//! Errs on the side of over-masking: a masked `token: string` in a video is a minor annoyance;
//! an exposed key cannot be undone.

use std::borrow::Cow;
use std::ops::Range;

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::Color;
use alacritty_terminal::Term;

/// State carried from one line to the next.
#[derive(Clone, Copy, Default)]
struct Scan {
    /// Inside a private key (`-----BEGIN … PRIVATE KEY-----`): every full line is masked
    /// until the `-----END` line.
    pem: bool,
}

/// What kind of file this is, inferred from its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileKind {
    Plain,
    /// `.env`, `.npmrc`, `credentials`…: masks the value of every `KEY=value`.
    Env,
    /// A private key (`id_ed25519`, `*.pem`…): masks everything.
    Key,
}

pub fn file_kind(name: &str) -> FileKind {
    let name = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    let key_ext = [".pem", ".key", ".p12", ".pfx", ".ppk"];
    if name.starts_with("id_") && !name.ends_with(".pub") || key_ext.iter().any(|e| name.ends_with(e)) {
        return FileKind::Key;
    }
    let env = name.starts_with(".env")
        || name.ends_with(".env")
        || [".npmrc", ".netrc", ".pypirc", ".pgpass", "credentials", ".git-credentials", ".dev.vars"]
            .contains(&name.as_str());
    if env {
        FileKind::Env
    } else {
        FileKind::Plain
    }
}

/// Ranges to mask on each line of a file named `name` (consecutive lines).
pub fn find_file(lines: &[&[char]], name: &str) -> Vec<Vec<Range<usize>>> {
    match file_kind(name) {
        FileKind::Key => lines.iter().map(|l| trimmed(l).into_iter().collect()).collect(),
        kind => find_lines(lines, kind == FileKind::Env),
    }
}

/// Ranges to mask on each line of `lines` (consecutive): multiple adjacent `KEY=value`
/// assignments look like a dumped `.env` (`cat .env`, `env`), so every value is masked.
/// With `env`, values are masked even on standalone lines.
pub fn find_lines(lines: &[&[char]], env: bool) -> Vec<Vec<Range<usize>>> {
    let assign: Vec<Option<usize>> = lines.iter().map(|l| assignment(l)).collect();
    let filler: Vec<bool> = lines.iter().map(|l| blank_or_comment(l)).collect();
    let mut scan = Scan::default();
    let mut out: Vec<Vec<Range<usize>>> = Vec::with_capacity(lines.len());
    for (i, l) in lines.iter().enumerate() {
        if !scan.pem && contains(l, "-----END") && contains(l, "PRIVATE KEY") {
            headless_key(lines, &mut out);
        }
        let value = assign[i].filter(|_| env || near_assignment(&assign, &filler, i));
        out.push(find(l, &mut scan, value));
    }
    out
}

/// The end of a private key whose beginning isn't visible (`tail`, or already scrolled off):
/// masks preceding base64-only lines. `out` runs up to the line just above `-----END`.
fn headless_key(lines: &[&[char]], out: &mut [Vec<Range<usize>>]) {
    // The last line of a key holds the remainder; all preceding lines are full width.
    let mut min = 4;
    for i in (0..out.len()).rev() {
        let Some(r) = base64_row(lines[i]).filter(|r| r.len() >= min) else { break };
        out[i] = vec![r];
        min = 24;
    }
}

/// Locates the base64 payload on a line containing nothing else (ignoring borders and line numbers).
fn base64_row(l: &[char]) -> Option<Range<usize>> {
    let end = l.iter().rposition(|&c| !c.is_whitespace() && !border(c))? + 1;
    let start = l[..end].iter().rposition(|&c| c.is_whitespace() || border(c)).map_or(0, |i| i + 1);
    let all = l[start..end].iter().all(|&c| c.is_ascii_alphanumeric() || "+/=".contains(c));
    (all && l[..start].iter().all(|&c| decoration(c))).then_some(start..end)
}

/// Ranges to mask in a single standalone line of text.
pub fn secrets(l: &[char]) -> Vec<Range<usize>> {
    find(l, &mut Scan::default(), None)
}

/// Returns `s` with every character of its secrets replaced by `•`.
pub fn mask(s: &str) -> Cow<'_, str> {
    // Shortest possible match: a single-character value after `token=`.
    if s.len() < 3 {
        return Cow::Borrowed(s);
    }
    let chars: Vec<char> = s.chars().collect();
    let lines: Vec<&[char]> = chars.split(|&c| c == '\n').collect();
    let found = if lines.len() == 1 { vec![secrets(&chars)] } else { find_lines(&lines, false) };
    if found.iter().all(Vec::is_empty) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    for (n, (l, ranges)) in lines.iter().zip(&found).enumerate() {
        if n > 0 {
            out.push('\n');
        }
        out.extend(l.iter().enumerate().map(|(i, &c)| if hides(ranges, i) && !c.is_whitespace() { '•' } else { c }));
    }
    Cow::Owned(out)
}

/// Like `mask`, for a command from a permissions prompt: read from the screen where the app
/// wrapped it across rows that are joined here with a space. Anything following a key that
/// looks like its continuation is masked as well.
pub fn mask_command(s: &str) -> Cow<'_, str> {
    let mut chars: Vec<char> = s.chars().collect();
    let mut changed = false;
    for r in secrets(&chars) {
        let (mut end, mut rest) = (r.end, r.end);
        while chars.get(rest) == Some(&' ') {
            let word = chars[rest + 1..].iter().take_while(|c| c.is_ascii_graphic()).count();
            let w = &chars[rest + 1..rest + 1 + word];
            let key = word >= 8
                && w[0] != '-'
                && w.iter().all(|c| c.is_ascii_alphanumeric() || "_-+/=.'\"".contains(*c))
                && w.iter().any(char::is_ascii_digit)
                && w.iter().any(char::is_ascii_alphabetic);
            if !key {
                break;
            }
            rest += 1 + word;
            end = rest;
        }
        for c in chars[r.start..end].iter_mut().filter(|c| !c.is_whitespace()) {
            *c = '•';
            changed = true;
        }
    }
    if changed {
        Cow::Owned(chars.into_iter().collect())
    } else {
        Cow::Borrowed(s)
    }
}

/// Whether `i` falls inside any of the (sorted) `ranges`.
pub fn hides(ranges: &[Range<usize>], i: usize) -> bool {
    ranges.iter().any(|r| r.contains(&i))
}

// ───────────────────────── Terminal grid ─────────────────────────

/// Cells to mask in the visible viewport of a terminal.
#[derive(Default)]
pub struct Mask {
    cols: usize,
    bits: Vec<bool>,
}

impl Mask {
    pub fn hides(&self, row: usize, col: usize) -> bool {
        !self.bits.is_empty() && self.bits.get(row * self.cols + col).copied().unwrap_or(false)
    }

    /// Contiguous masked runs: `(row, first_col, last_col)`.
    pub fn runs(&self) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        if self.cols == 0 {
            return out;
        }
        for (row, cells) in self.bits.chunks(self.cols).enumerate() {
            let mut c = 0;
            while c < cells.len() {
                if !cells[c] {
                    c += 1;
                    continue;
                }
                let start = c;
                while c + 1 < cells.len() && cells[c + 1] {
                    c += 1;
                }
                out.push((row, start, c));
                c += 1;
            }
        }
        out
    }
}

/// How many lines above the viewport to scan to detect whether we are inside a private key
/// (an 8192-bit RSA key spans ~100 lines) or a `.env` block that started further up.
const LOOKBACK: i32 = 256;
/// Maximum number of soft-wrapped rows to follow outside the viewport.
const WRAP_LIMIT: i32 = 64;

/// Cells containing secrets across the `rows` visible lines of `term`. Joins soft-wrapped
/// rows so a token split across two lines is masked in full.
pub fn grid<T>(term: &Term<T>) -> Mask {
    let grid = term.grid();
    let rows = term.screen_lines();
    let cols = term.columns();
    if cols == 0 || rows == 0 {
        return Mask::default();
    }
    let offset = grid.display_offset() as i32;
    let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
    let (first, last) = (-offset, rows as i32 - 1 - offset);
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut start = (first - LOOKBACK).max(top);
    let floor = (start - WRAP_LIMIT).max(top);
    while start > floor && wraps(start - 1) {
        start -= 1;
    }
    let mut end = last.min(bottom);
    let ceil = (end + WRAP_LIMIT).min(bottom);
    while end < ceil && wraps(end) {
        end += 1;
    }

    // Single text buffer. Record the start of each logical line and revisit the grid to map
    // character indices back to cells only when there is actually something to mask.
    let mut text = Vec::with_capacity((end - start + 1) as usize * cols);
    let mut lines = vec![(start, 0)];
    for l in start..=end {
        let row = &grid[Line(l)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                text.push(cell.c);
            }
        }
        if !wraps(l) || l == end {
            lines.push((l + 1, text.len()));
        }
    }
    let refs: Vec<&[char]> = lines.windows(2).map(|w| &text[w[0].1..w[1].1]).collect();
    let mut mask = Mask { cols, bits: Vec::new() };
    for (ranges, line) in find_lines(&refs, false).into_iter().zip(lines.windows(2)) {
        let from = line[0].0;
        let until = line[1].0.min(last + 1);
        if ranges.is_empty() || until <= first {
            continue;
        }
        let mut ranges = ranges.into_iter();
        let mut range = ranges.next().unwrap();
        let mut i = 0;
        'rows: for l in from..until {
            let row = &grid[Line(l)];
            for c in 0..cols {
                let cell = &row[Column(c)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                if i == range.end {
                    let Some(next) = ranges.next() else { break 'rows };
                    range = next;
                }
                if i >= range.start && l >= first {
                    if mask.bits.is_empty() {
                        mask.bits = vec![false; rows * cols];
                    }
                    let at = (l - first) as usize * cols + c;
                    mask.bits[at] = true;
                    if cell.flags.contains(Flags::WIDE_CHAR) && c + 1 < cols {
                        mask.bits[at + 1] = true;
                    }
                }
                i += 1;
            }
        }
    }
    hard_wraps(term, &mut mask, first, last);
    mask
}

/// Vertical border character used by an app to separate columns.
fn border(c: char) -> bool {
    matches!(c, '│' | '┃' | '║' | '▏' | '▕' | '▌' | '▐' | '|')
}

/// Trailing slack allowed between the end of an app-wrapped row and its box border, panel
/// edge, or screen edge when borderless (Claude Code leaves a margin).
const BOX_SLACK: usize = 2;
const PANEL_SLACK: usize = 4;
const EDGE_SLACK: usize = 10;
/// Maximum panel boundaries considered between two rows, including screen edges.
const PANEL_EDGES: usize = 12;

/// Text in a row between two vertical borders: columns `start..end`, with right border at `to`.
#[derive(Clone, Copy)]
struct Segment {
    start: usize,
    end: usize,
    to: usize,
    /// Reaches the border: the app may have wrapped a word here.
    full: bool,
    /// Consists of a single word.
    solid: bool,
}

/// The effective background color shown behind a cell.
fn back(cell: &Cell) -> Color {
    if cell.flags.contains(Flags::INVERSE) {
        cell.fg
    } else {
        cell.bg
    }
}

/// Masks the continuation on the next row of a secret that the app itself hard-wrapped: boxes
/// and margins in Claude Code and similar TUIs write each row independently without terminal
/// soft-wrapping, which would otherwise leave the rest of the key exposed.
///
/// Joins each row segment reaching its edge with the first word of the segment below and scans
/// the combined string, so the next row is only masked when it continues a secret.
fn hard_wraps<T>(term: &Term<T>, mask: &mut Mask, first: i32, last: i32) {
    let grid = term.grid();
    let cols = term.columns();
    let top = (first - WRAP_LIMIT).max(term.topmost_line().0);
    let bottom = (last + WRAP_LIMIT).min(term.bottommost_line().0);

    let mut all: Vec<Segment> = Vec::new();
    let mut index = vec![0];
    // Columns where the background color changes: edges of a borderless panel.
    let mut shades: Vec<usize> = Vec::new();
    let mut shade_index = vec![0];
    let mut pieces: Vec<Segment> = Vec::new();
    let mut piece_index = vec![0];
    for l in top..=bottom {
        let row = &grid[Line(l)];
        segments(row, 0..cols, EDGE_SLACK, |s| all.push(s));
        index.push(all.len());
        shades.extend((1..cols).filter(|&c| back(&row[Column(c)]) != back(&row[Column(c - 1)])));
        shade_index.push(shades.len());
        spaced(row, |s| pieces.push(s));
        piece_index.push(pieces.len());
    }
    let row = |l: i32| &all[index[(l - top) as usize]..index[(l - top) as usize + 1]];
    let below = |l: i32, to: usize| row(l).iter().find(|s| s.to == to).copied();
    let shade = |l: i32| &shades[shade_index[(l - top) as usize]..shade_index[(l - top) as usize + 1]];

    let columns = |l: i32| {
        let i = usize::try_from(l - top).ok()?;
        pieces.get(*piece_index.get(i)?..*piece_index.get(i + 1)?)
    };
    let mut edges: Vec<usize> = Vec::new();
    let mut wraps = Wraps { term, mask, first, last, bottom, text: Vec::new(), cells: Vec::new() };
    for l in top..=last.min(bottom - 1) {
        for seg in row(l).iter().filter(|s| s.full) {
            // Mid-block of full rows: already scanned starting from the first row.
            if seg.solid && l > top && below(l - 1, seg.to).is_some_and(|s| s.full && s.solid) {
                continue;
            }
            // Without a box, treat the margin as app-owned only if there is also a left margin.
            wraps.follow(*seg, l, |line| {
                below(line, seg.to).filter(|n| seg.to < cols || seg.end == cols || n.start >= 2)
            });
        }
        // Columns separated only by whitespace: nothing marks where each ends, so the row below
        // must align with the column start above and look like part of a key.
        if let Some((here, next)) = columns(l).zip(columns(l + 1)) {
            for seg in here.iter().filter(|s| here.len() > 1 || next.len() > 1 || s.start > 0) {
                let below = |line: i32| {
                    let n = columns(line)?.iter().find(|n| n.start == seg.start && n.end <= seg.end)?;
                    let word = (n.start..n.end).map(|c| grid[Line(line)][Column(c)].c).take_while(|c| *c > ' ');
                    key_piece(word, line == l + 1).then_some(*n)
                };
                if below(l + 1).is_some() {
                    wraps.follow(*seg, l, below);
                }
            }
        }
        // Borderless panel: the background changes at the same columns on both rows. A highlighted
        // span inside the panel won't match unless it ends at the same column on both rows, so we
        // try all pairs. Too many transitions indicates an image.
        edges.clear();
        edges.push(0);
        edges.extend(shade(l).iter().copied().filter(|c| shade(l + 1).binary_search(c).is_ok()));
        edges.push(cols);
        if edges.len() == 2 || edges.len() > PANEL_EDGES {
            continue;
        }
        for (i, &to) in edges.iter().enumerate().skip(1) {
            if (to.saturating_sub(PANEL_SLACK)..to).all(|c| grid[Line(l)][Column(c)].c <= ' ') {
                continue;
            }
            for &from in edges[..i].iter().filter(|&&from| (from, to) != (0, cols)) {
                let panel = |l: i32| {
                    let mut found = None;
                    if [from, to].iter().all(|c| *c == 0 || *c == cols || shade(l).binary_search(c).is_ok()) {
                        segments(&grid[Line(l)], from..to, PANEL_SLACK, |s| found = Some(s));
                    }
                    found.filter(|s| s.to == to)
                };
                let Some(seg) = panel(l).filter(|s| s.full) else { continue };
                if seg.solid && l > top && panel(l - 1).is_some_and(|s| s.full && s.solid) {
                    continue;
                }
                wraps.follow(seg, l, panel);
            }
        }
    }
}

/// Text segments in a row separated by two or more spaces, or by a border.
fn spaced(row: &Row<Cell>, mut found: impl FnMut(Segment)) {
    let (mut start, mut end, mut gaps) = (0, 0, false);
    for c in 0..=row.len() {
        let ch = if c < row.len() { row[Column(c)].c } else { '│' };
        let blank = ch <= ' ' && !row[Column(c)].flags.contains(Flags::WIDE_CHAR_SPACER);
        if end > 0 && (border(ch) || (blank && c > end)) {
            found(Segment { start, end, to: end, full: true, solid: !gaps });
            (end, gaps) = (0, false);
        } else if !blank && !border(ch) {
            if end == 0 {
                start = c;
            } else if end < c {
                gaps = true;
            }
            end = c + 1;
        }
    }
}

/// Whether `word` could be a fragment of a key. The first fragment must mix uppercase, lowercase,
/// and digits (excluding hashes, dates, and paths); subsequent fragments only need a digit.
fn key_piece(word: impl Iterator<Item = char>, first: bool) -> bool {
    let (mut upper, mut lower, mut digit, mut len) = (false, false, false, 0);
    for c in word {
        if !(c.is_ascii_alphanumeric() || "-_+/=.".contains(c)) {
            return false;
        }
        upper |= c.is_ascii_uppercase();
        lower |= c.is_ascii_lowercase();
        digit |= c.is_ascii_digit();
        len += 1;
    }
    digit && (!first || (upper && lower && len >= 8))
}

/// Text segments within columns `span` of a row, delimited by vertical borders.
fn segments(row: &Row<Cell>, span: Range<usize>, slack: usize, mut found: impl FnMut(Segment)) {
    let (mut start, mut end, mut gaps) = (0, 0, false);
    for c in span.start..=span.end {
        let ch = if c < span.end { row[Column(c)].c } else { '│' };
        if border(ch) {
            if end > 0 {
                let slack = if c < span.end { BOX_SLACK } else { slack };
                // Rows soft-wrapped by the terminal were already scanned as a single logical line.
                let wrapped = c == row.len() && row[Column(c - 1)].flags.contains(Flags::WRAPLINE);
                found(Segment { start, end, to: c, full: end + slack >= c && !wrapped, solid: !gaps });
            }
            (end, gaps) = (0, false);
        } else if ch > ' ' {
            if end == 0 {
                start = c;
            } else if end < c {
                gaps = true;
            }
            end = c + 1;
        }
    }
}

/// Shared state for `hard_wraps` lookups; `text` and `cells` buffers are reused across calls.
struct Wraps<'a, T> {
    term: &'a Term<T>,
    mask: &'a mut Mask,
    first: i32,
    last: i32,
    bottom: i32,
    text: Vec<char>,
    cells: Vec<(i32, usize)>,
}

impl<T> Wraps<'_, T> {
    /// Joins `seg` on row `l` with its continuations on subsequent rows (`below`) and masks any
    /// secrets in the combined text.
    fn follow(&mut self, seg: Segment, l: i32, below: impl Fn(i32) -> Option<Segment>) {
        let grid = self.term.grid();
        let (rows, cols) = (self.term.screen_lines(), self.term.columns());
        let at = |l: i32, c: usize| &grid[Line(l)][Column(c)];
        self.text.clear();
        self.cells.clear();
        let (mut cur, mut line) = (seg, l);
        let mut to = cur.end;
        loop {
            for c in cur.start..to {
                let cell = at(line, c);
                if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    self.text.push(cell.c);
                    self.cells.push((line, c));
                }
            }
            // Intermediate rows are full-width, extending to the same column as the first.
            let whole = line == l || (to == cur.end && cur.solid && cur.end == seg.end);
            if !whole || line == self.bottom || line - l >= WRAP_LIMIT {
                break;
            }
            line += 1;
            let Some(next) = below(line).filter(|n| n.end <= seg.end) else { break };
            let Some(end) = continuation(|c| at(line, c).c, next) else { break };
            (cur, to) = (next, end);
        }
        if line == l || self.cells.last().is_none_or(|(r, _)| *r < self.first) {
            return;
        }
        for (r, c) in secrets(&self.text).into_iter().flatten().map(|i| self.cells[i]) {
            if (self.first..=self.last).contains(&r) {
                if self.mask.bits.is_empty() {
                    self.mask.bits = vec![false; rows * cols];
                }
                self.mask.bits[(r - self.first) as usize * cols + c] = true;
            }
        }
    }
}

/// End column of the first word in `s` if it can continue a split key: neither another field
/// (`PORT=3000`, `name: x`, `"key": …`) nor box-drawing/quoted text.
fn continuation(at: impl Fn(usize) -> char, s: Segment) -> Option<usize> {
    let end = (s.start..s.end).find(|&c| !at(c).is_ascii_graphic()).unwrap_or(s.end);
    let word: Vec<char> = (s.start..end).map(at).collect();
    let quoted = word.first().is_none_or(|c| "\"'`([{<".contains(*c));
    let field = word.last() == Some(&':') || assignment(&word).is_some_and(|v| v < word.len());
    (!quoted && !field).then_some(end)
}

// ───────────────────────── Single line ─────────────────────────

/// Ranges to mask on line `l`. `env_value` is the start index of a `.env` assignment value.
fn find(l: &[char], scan: &mut Scan, env_value: Option<usize>) -> Vec<Range<usize>> {
    if l.iter().all(|&c| c == ' ') {
        return Vec::new();
    }
    if scan.pem {
        if contains(l, "-----END") {
            scan.pem = false;
            return Vec::new();
        }
        return trimmed(l).into_iter().collect();
    }
    if contains(l, "-----BEGIN") && contains(l, "PRIVATE KEY") && !contains(l, "-----END") {
        scan.pem = true;
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(v) = env_value {
        out.extend(value_at(l, v, Mode::Loose));
    }
    named_values(l, &mut out);
    known_tokens(l, &mut out);
    url_passwords(l, &mut out);
    merge(out)
}

fn merge(mut v: Vec<Range<usize>>) -> Vec<Range<usize>> {
    v.retain(|r| r.start < r.end);
    if v.len() > 1 {
        crate::sort::by_key(&mut v, |r| r.start);
        v.dedup_by(|next, prev| {
            if next.start > prev.end {
                return false;
            }
            prev.end = prev.end.max(next.end);
            true
        });
    }
    v
}

fn trimmed(l: &[char]) -> Option<Range<usize>> {
    let a = l.iter().position(|c| !c.is_whitespace())?;
    let b = l.iter().rposition(|c| !c.is_whitespace())?;
    Some(a..b + 1)
}

/// Whether ASCII pattern `pat` occurs in `l`.
fn contains(l: &[char], pat: &str) -> bool {
    l.len() >= pat.len() && (0..=l.len() - pat.len()).any(|i| starts_with(l, i, pat))
}

fn starts_with(l: &[char], i: usize, pat: &str) -> bool {
    pat.chars().enumerate().all(|(k, c)| l.get(i + k) == Some(&c))
}

fn starts_with_ci(l: &[char], i: usize, pat: &str) -> bool {
    pat.chars().enumerate().all(|(k, c)| l.get(i + k).is_some_and(|x| x.eq_ignore_ascii_case(&c)))
}

/// Characters allowed before an assignment on a line: indentation, line numbers, diff
/// `+`/`-` markers, and borders drawn by `bat`, Claude Code, etc.
fn decoration(c: char) -> bool {
    c.is_whitespace() || c.is_ascii_digit() || "│|┃+-−>●⎿:*•·~".contains(c)
}

/// `KEY=value` (or `export KEY=value`) without spaces around `=`, as in a `.env` file or `env`
/// output: returns the start index of the value.
fn assignment(l: &[char]) -> Option<usize> {
    let mut i = l.iter().position(|&c| !decoration(c))?;
    if starts_with(l, i, "export ") {
        i += 7;
        while l.get(i).is_some_and(|c| *c == ' ') {
            i += 1;
        }
    }
    if !l.get(i).is_some_and(|c| c.is_ascii_alphabetic() || *c == '_') {
        return None;
    }
    while l.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.') {
        i += 1;
    }
    (l.get(i) == Some(&'=') && l.get(i + 1) != Some(&'=')).then_some(i + 1)
}

/// Empty line or comment (`# Database`), which separates groups of keys in a `.env` file.
fn blank_or_comment(l: &[char]) -> bool {
    match l.iter().position(|&c| !decoration(c)) {
        None => true,
        Some(i) => l[i] == '#',
    }
}

/// Whether another assignment appears immediately above or below line `i` (skipping up to two
/// blank or comment lines).
fn near_assignment(assign: &[Option<usize>], filler: &[bool], i: usize) -> bool {
    let up = (0..i).rev().take(3).find(|&j| !filler[j]);
    let down = (i + 1..assign.len()).take(3).find(|&j| !filler[j]);
    up.is_some_and(|j| assign[j].is_some()) || down.is_some_and(|j| assign[j].is_some())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Shell or `.env` `KEY=value`: mask any value.
    Loose,
    /// `key: value` (YAML, JSON, HTTP headers): skip values that look like code or types.
    Colon,
    /// `key = value` in source code: also skip bare variable names (`token = next`).
    Code,
}

/// Delimiter terminating an unquoted value.
fn value_end(c: char) -> bool {
    c.is_whitespace() || ",;)}]\"'`".contains(c)
}

/// Value starting at `v`: inside quotes, or up to the first delimiter.
fn value_at(l: &[char], v: usize, mode: Mode) -> Option<Range<usize>> {
    let q = *l.get(v)?;
    if q == '"' || q == '\'' || q == '`' {
        let mut j = v + 1;
        while j < l.len() && l[j] != q {
            j += if l[j] == '\\' { 2 } else { 1 };
        }
        let end = j.min(l.len());
        let inner = &l[v + 1..end];
        if mode != Mode::Loose && (inner.starts_with(&['$', '{']) || inner.starts_with(&['{', '{'])) {
            return None;
        }
        return (end > v + 1).then_some(v + 1..end);
    }
    // `TOKEN=$GITHUB_TOKEN`: a shell variable reference, not a secret.
    if q == '$' && l.get(v + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == '_' || *c == '{') {
        return None;
    }
    let mut j = v;
    while j < l.len() && !value_end(l[j]) {
        j += 1;
    }
    if j == v {
        return None;
    }
    // `Bearer xxx`: the secret is the token that follows.
    for scheme in ["bearer", "basic", "token"] {
        if j - v == scheme.len() && starts_with_ci(l, v, scheme) && l.get(j) == Some(&' ') {
            return value_at(l, j + 1, Mode::Loose);
        }
    }
    if mode == Mode::Loose {
        return Some(v..j);
    }
    let tok: String = l[v..j].iter().collect();
    (!looks_like_code(&tok, mode == Mode::Code)).then_some(v..j)
}

/// A value that is source code rather than a literal secret: a call, shell variable, type
/// (`token: string`), `process.env.X`, etc.
fn looks_like_code(tok: &str, code: bool) -> bool {
    const WORDS: &[&str] = &[
        "true",
        "false",
        "null",
        "none",
        "nil",
        "undefined",
        "string",
        "str",
        "&str",
        "number",
        "int",
        "integer",
        "bool",
        "boolean",
        "any",
        "unknown",
        "void",
        "never",
        "object",
        "bytes",
        "secret",
        "secretstr",
        "redacted",
        "hidden",
        "required",
        "optional",
        "string?",
        "string,",
    ];
    let lower = tok.to_ascii_lowercase();
    if tok.contains('(') || tok.starts_with(['$', '{', '[', '<', '&', '*', '!', '%', '@', '?', '=']) {
        return true;
    }
    if WORDS.contains(&lower.as_str()) || lower.chars().all(|c| c == '*' || c == 'x' || c == '•' || c == '.') {
        return true;
    }
    // `opts.token`, `process.env.API_KEY`: a dotted identifier chain with no digits.
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let chain = tok.split('.').all(ident);
    if chain && tok.contains('.') && !tok.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    // In code, `token = next` assigns from a variable.
    code && chain && !tok.chars().any(|c| c.is_ascii_digit())
}

/// Splits an identifier into lowercase words: `OPENAI_API_KEY` → openai, api, key; `apiKey` → api, key.
fn words(name: &[char]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &c) in name.iter().enumerate() {
        let camel =
            c.is_ascii_uppercase() && i > 0 && (name[i - 1].is_ascii_lowercase() || name[i - 1].is_ascii_digit());
        if c == '_' || c == '-' || c == '.' || camel {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            if c == '_' || c == '-' || c == '.' {
                continue;
            }
        }
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether an identifier name implies its value is a secret.
fn secret_name(name: &[char]) -> bool {
    const ANYWHERE: &[&str] = &[
        "secret",
        "secrets",
        "password",
        "passwd",
        "passphrase",
        "credential",
        "credentials",
        "apikey",
        "privatekey",
        "secretkey",
        "accesskey",
        "authtoken",
        "accesstoken",
        "refreshtoken",
    ];
    // Only when it is the final word (`max_tokens` is not a secret; `GITHUB_TOKEN` is).
    const LAST: &[&str] = &["token", "cookie", "dsn", "authorization", "auth", "key", "pass", "pwd", "pw"];
    // Too generic on their own (`key="item-1"` in JSX, `PWD=/Users/…`).
    const NOT_ALONE: &[&str] = &["key", "pass", "pwd", "pw"];
    let w = words(name);
    let Some(last) = w.last() else { return false };
    if w.iter().any(|x| ANYWHERE.contains(&x.as_str())) {
        return true;
    }
    if w.len() == 2 && w[0] == "old" && w[1] == "pwd" {
        return false;
    }
    LAST.contains(&last.as_str()) && (w.len() > 1 || !NOT_ALONE.contains(&last.as_str()))
}

/// Values assigned to secret-like names: `API_KEY=…`, `"apiKey": "…"`, `password: …`,
/// `Authorization: Bearer …`, `--token …`.
fn named_values(l: &[char], out: &mut Vec<Range<usize>>) {
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.';
    let mut i = 0;
    while i < l.len() {
        let c = l[i];
        let prev = if i > 0 { l[i - 1] } else { ' ' };
        let glued =
            prev.is_ascii_alphanumeric() || prev == '_' || (prev == '-' && i > 1 && l[i - 2].is_ascii_alphanumeric());
        if !(c.is_ascii_alphabetic() || c == '_') || glued {
            i += 1;
            continue;
        }
        let s = i;
        while i < l.len() && name_char(l[i]) {
            i += 1;
        }
        let mut e = i;
        while e > s && (l[e - 1] == '.' || l[e - 1] == '-') {
            e -= 1;
        }
        let mut j = e;
        if (prev == '"' || prev == '\'') && l.get(j) == Some(&prev) {
            j += 1;
        }
        let before = j;
        while l.get(j) == Some(&' ') {
            j += 1;
        }
        let spaced_before = j > before;
        let (sep, len) = if starts_with(l, j, "=>") || starts_with(l, j, ":=") {
            (Some(Mode::Code), 2)
        } else if l.get(j) == Some(&'=') && l.get(j + 1) != Some(&'=') {
            (Some(Mode::Loose), 1)
        } else if l.get(j) == Some(&':') && !matches!(l.get(j + 1), Some(':' | '/')) {
            (Some(Mode::Colon), 1)
        } else {
            (None, 0)
        };
        let v;
        let mut mode;
        match sep {
            Some(m) => {
                mode = m;
                let after = j + len;
                v = after + l[after.min(l.len())..].iter().take_while(|c| **c == ' ').count();
                if mode == Mode::Loose && (spaced_before || v > after) {
                    mode = Mode::Code;
                }
            },
            // `--token xxx`, `--password xxx`.
            None if s >= 1 && l[s - 1] == '-' && j == before + 1 && l.get(j).is_some_and(|c| *c != '-') => {
                mode = Mode::Loose;
                v = j;
            },
            None => continue,
        }
        // The key in remote.json: 32 bytes in unpadded base64url.
        if l[s..e] == ['k', 'e', 'y'] && l.get(v) == Some(&'"') && pairing_key(l, v + 1) {
            out.push(v + 1..v + 44);
            i = v + 44;
            continue;
        }
        if !secret_name(&l[s..e]) {
            continue;
        }
        if let Some(r) = value_at(l, v, mode) {
            i = i.max(r.end);
            out.push(r);
        }
    }
}

/// Known key formats identified by prefix: `(prefix, min_body_len, charset, require_digit)`.
#[derive(Clone, Copy)]
enum Set {
    /// Letters, digits, `_`, and `-`.
    Word,
    /// Letters and digits.
    Alnum,
    /// Uppercase letters and digits (AWS).
    Upper,
    /// Letters, digits, `_`, `-`, and `.` (SendGrid).
    Dotted,
}

const TOKENS: &[(&str, usize, Set, bool)] = &[
    ("sk-ant-", 20, Set::Word, false),
    ("sk-proj-", 20, Set::Word, false),
    ("sk-or-", 20, Set::Word, false),
    ("sk-", 20, Set::Word, true),
    ("sk_live_", 16, Set::Alnum, false),
    ("sk_test_", 16, Set::Alnum, false),
    ("rk_live_", 16, Set::Alnum, false),
    ("rk_test_", 16, Set::Alnum, false),
    ("whsec_", 20, Set::Alnum, false),
    ("ghp_", 30, Set::Alnum, false),
    ("gho_", 30, Set::Alnum, false),
    ("ghu_", 30, Set::Alnum, false),
    ("ghs_", 30, Set::Alnum, false),
    ("ghr_", 30, Set::Alnum, false),
    ("github_pat_", 40, Set::Word, false),
    ("glpat-", 20, Set::Word, false),
    ("xoxb-", 10, Set::Word, false),
    ("xoxp-", 10, Set::Word, false),
    ("xoxa-", 10, Set::Word, false),
    ("xoxr-", 10, Set::Word, false),
    ("xoxs-", 10, Set::Word, false),
    ("xoxe-", 10, Set::Word, false),
    ("AIza", 30, Set::Word, false),
    ("AKIA", 16, Set::Upper, false),
    ("ASIA", 16, Set::Upper, false),
    ("npm_", 30, Set::Alnum, false),
    ("hf_", 30, Set::Alnum, false),
    ("gsk_", 30, Set::Alnum, false),
    ("xai-", 30, Set::Alnum, false),
    ("r8_", 30, Set::Alnum, false),
    ("sbp_", 30, Set::Alnum, false),
    ("lin_api_", 30, Set::Alnum, false),
    ("dop_v1_", 40, Set::Alnum, false),
    ("pypi-", 50, Set::Word, false),
    ("shpat_", 30, Set::Alnum, false),
    ("shpss_", 30, Set::Alnum, false),
    ("re_", 20, Set::Word, true),
    ("SG.", 30, Set::Dotted, false),
    ("AGE-SECRET-KEY-", 30, Set::Upper, false),
    ("xapp-", 10, Set::Word, false),
    ("hvs.", 20, Set::Word, false),
    ("hvb.", 20, Set::Word, false),
    ("dckr_pat_", 20, Set::Word, false),
    ("dckr_oat_", 20, Set::Word, false),
    ("ya29.", 20, Set::Dotted, false),
    ("GOCSPX-", 20, Set::Word, false),
    ("dp.pt.", 30, Set::Alnum, false),
    ("dp.st.", 30, Set::Dotted, false),
];

/// Minimum visible body length to treat a `…`-truncated token as a key (also requires a digit
/// or uppercase letter so `npm_config…` does not match).
const CUT: usize = 6;

fn in_set(c: char, set: Set) -> bool {
    match set {
        Set::Word => c.is_ascii_alphanumeric() || c == '_' || c == '-',
        Set::Alnum => c.is_ascii_alphanumeric(),
        Set::Upper => c.is_ascii_uppercase() || c.is_ascii_digit(),
        Set::Dotted => c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.',
    }
}

fn pairing_key(l: &[char], start: usize) -> bool {
    l.get(start..start + 43).is_some_and(|key| key.iter().all(|&c| in_set(c, Set::Word)))
}

/// Known-format keys (`sk-…`, `ghp_…`, `AKIA…`, JWT, `Bearer …`), wherever they appear.
fn known_tokens(l: &[char], out: &mut Vec<Range<usize>>) {
    for i in 0..l.len() {
        let c = l[i];
        if c == '#' && i > 0 && l[i - 1] == '/' && pairing_key(l, i + 1) {
            out.push(i + 1..i + 44);
            continue;
        }
        if i > 0 && (l[i - 1].is_ascii_alphanumeric() || l[i - 1] == '_') {
            continue;
        }
        if !matches!(
            c,
            's' | 'r' | 'w' | 'g' | 'x' | 'A' | 'n' | 'h' | 'l' | 'd' | 'p' | 'S' | 'e' | 'B' | 'b' | 'y' | 'G'
        ) {
            continue;
        }
        if c == 'e' {
            if let Some(end) = jwt(l, i) {
                out.push(i..end);
            }
            continue;
        }
        if c == 'B' || c == 'b' {
            if starts_with_ci(l, i, "bearer ") {
                let v = i + 7;
                let n = l[v..].iter().take_while(|c| c.is_ascii_alphanumeric() || "._~+/=-".contains(**c)).count();
                if n >= 16 {
                    out.push(v..v + n);
                }
            }
            continue;
        }
        for &(prefix, min, set, digit) in TOKENS {
            if prefix.as_bytes()[0] as char != c || !starts_with(l, i, prefix) {
                continue;
            }
            let b = i + prefix.len();
            let n = l[b..].iter().take_while(|c| in_set(**c, set)).count();
            let body = &l[b..b + n];
            let cut = n >= CUT
                && l.get(b + n) == Some(&'…')
                && body.iter().any(|c| c.is_ascii_digit() || c.is_ascii_uppercase());
            if (n >= min || cut) && (!digit || body.iter().any(char::is_ascii_digit)) {
                out.push(i..b + n);
            }
            break;
        }
    }
}

/// End index of a JWT (`eyJ….eyJ….signature`) starting at `i`.
fn jwt(l: &[char], i: usize) -> Option<usize> {
    if !starts_with(l, i, "eyJ") {
        return None;
    }
    let part = |from: usize| {
        l[from.min(l.len())..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == '_' || **c == '-').count()
    };
    let a = part(i);
    let b0 = i + a + 1;
    if a < 10 || l.get(i + a) != Some(&'.') {
        return None;
    }
    let b = part(b0);
    let c0 = b0 + b + 1;
    if b < 10 || l.get(b0 + b) != Some(&'.') {
        return None;
    }
    let c = part(c0);
    (c >= 8).then_some(c0 + c)
}

/// Password embedded in a URL: `postgres://user:PASSWORD@host`.
fn url_passwords(l: &[char], out: &mut Vec<Range<usize>>) {
    let mut i = 0;
    while i + 3 <= l.len() {
        if !starts_with(l, i, "://") {
            i += 1;
            continue;
        }
        let a = i + 3;
        let end = a + l[a..].iter().take_while(|c| !c.is_whitespace() && !"/?#\"'<>)".contains(**c)).count();
        if let Some(at) = l[a..end].iter().rposition(|c| *c == '@').map(|k| a + k) {
            if let Some(colon) = l[a..at].iter().position(|c| *c == ':').map(|k| a + k) {
                if colon + 1 < at {
                    out.push(colon + 1..at);
                }
            }
        }
        i = end.max(i + 3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_pairing_links_and_settings() {
        let key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        assert_eq!(hidden(&format!("https://example.org/#{key}")), vec![key]);
        assert_eq!(hidden(&format!(r#""key": "{key}","#)), vec![key]);
        assert!(hidden(r#""key": "item-1""#).is_empty());
    }

    /// Masked substrings of a single standalone line.
    fn hidden(s: &str) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        find(&chars, &mut Scan::default(), None).into_iter().map(|r| chars[r].iter().collect()).collect()
    }

    fn hidden_lines(text: &str, env: bool) -> Vec<Vec<String>> {
        let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
        let refs: Vec<&[char]> = lines.iter().map(Vec::as_slice).collect();
        find_lines(&refs, env)
            .into_iter()
            .zip(&lines)
            .map(|(rs, l)| rs.into_iter().map(|r| l[r].iter().collect()).collect())
            .collect()
    }

    #[test]
    fn known_formats() {
        let openai = "sk-proj-abcDEF1234567890abcdefGHIJ";
        assert_eq!(hidden(&format!("key is {openai}.")), vec![openai]);
        let ant = "sk-ant-api03-AbCdEfGhIjKlMnOpQrStUv-1234";
        assert_eq!(hidden(&format!("\"{ant}\"")), vec![ant]);
        let gh = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
        assert_eq!(hidden(&format!("remote: {gh}")), vec![gh]);
        assert_eq!(hidden("id AKIAIOSFODNN7EXAMPLE ok"), vec!["AKIAIOSFODNN7EXAMPLE"]);
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        assert_eq!(hidden(&format!("token {jwt}")), vec![jwt]);
        assert_eq!(hidden("curl -H 'X: Bearer abcdefghijklmnop1234'"), vec!["abcdefghijklmnop1234"]);
        for token in [
            "AGE-SECRET-KEY-1QQPZRY9X8GF2TVDW0S3JN54KHCE6MUA7LQPZRY9X8GF2TVDW0S3J",
            "xapp-1-A0123456789-1234567890123-abcdef0123456789",
            "hvs.CAESIJ0123456789abcdefGHIJ_klm-nop",
            "dckr_pat_0123456789abcdefGHIJ-_x",
            "ya29.a0AfH6SMB0123456789-abc_def.ghi",
            "GOCSPX-0123456789abcdefGHIJ-_xyzAB",
            "dp.pt.0123456789abcdefghijABCDEFGHIJ0123456789",
        ] {
            assert_eq!(hidden(&format!("x {token}, y")), vec![token]);
        }
        // Truncated by the caller displaying it.
        assert_eq!(hidden("usa sk-proj-abcDEF1… para"), vec!["sk-proj-abcDEF1"]);
        assert!(hidden("npm_config… re_exportado… hvs.… sk-learn…").is_empty());
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for s in [
            "commit 942d864a3f8e2b1c0d9e8f7a6b5c4d3e2f1a0b9c",
            "desk-abcdefghijklmnopqrstuvwxyz",
            "sk-learn-is-a-python-library-for-ml",
            "max_tokens: 4096",
            "let tokens = lexer.tokens();",
            "PWD=/Users/midu/Dev",
            "<li key=\"item-1\">",
            "function login(password: string) {",
            "const token = req.headers.authorization",
            "if a == b && token == other {",
            "use crate::token::Kind;",
            "https://github.com/midudev/midterm",
        ] {
            assert!(hidden(s).is_empty(), "{s}: {:?}", hidden(s));
        }
    }

    #[test]
    fn values_with_secret_names() {
        assert_eq!(hidden("export OPENAI_API_KEY=abc123"), vec!["abc123"]);
        assert_eq!(hidden("  \"apiKey\": \"hunter2\","), vec!["hunter2"]);
        assert_eq!(hidden("password: supersecreta"), vec!["supersecreta"]);
        assert_eq!(hidden("db_password = \"x y z\""), vec!["x y z"]);
        assert_eq!(hidden("gh auth login --token abc123def"), vec!["abc123def"]);
        assert_eq!(hidden("mysql --password=s3cr3t -u root"), vec!["s3cr3t"]);
        assert_eq!(hidden("Authorization: Bearer abc.def"), vec!["abc.def"]);
        assert_eq!(hidden("SECRET_KEY_BASE=deadbeef"), vec!["deadbeef"]);
        assert_eq!(hidden("//registry.npmjs.org/:_authToken=npm_secret"), vec!["npm_secret"]);
        // A shell variable reference is not a secret.
        assert!(hidden("export TOKEN=$GITHUB_TOKEN").is_empty());
    }

    #[test]
    fn url_password() {
        assert_eq!(hidden("DATABASE_URL=postgres://midu:p4ss@db.example.com:5432/app"), vec!["p4ss"]);
        assert_eq!(hidden("git clone https://user:tok3n@github.com/a/b"), vec!["tok3n"]);
        assert!(hidden("ssh://git@github.com/a/b").is_empty());
    }

    #[test]
    fn env_dump_hides_every_value() {
        let env = "$ cat .env\n# Servidor\nPORT=3000\nNEXT_PUBLIC_URL=https://midu.dev\n\nSTRIPE=abc # pago\n";
        let got = hidden_lines(env, false);
        assert_eq!(got[2], vec!["3000"]);
        assert_eq!(got[3], vec!["https://midu.dev"]);
        assert_eq!(got[5], vec!["abc"]);
        assert!(got[0].is_empty() && got[1].is_empty());
        // A single standalone assignment is not a `.env` dump (unless in a `.env` file).
        assert!(hidden_lines("API_URL=http://localhost:3000 pnpm dev", false)[0].is_empty());
        assert_eq!(hidden_lines("PORT=3000", true)[0], vec!["3000"]);
        // With decorations from `bat` and diffs.
        let bat = "   1   │ HOST=localhost\n   2   │ USER=midu\n";
        assert_eq!(hidden_lines(bat, false), vec![vec!["localhost"], vec!["midu"]]);
    }

    #[test]
    fn private_key_block() {
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\nAAAEbm9uZQAAAAAAAAAB\n-----END OPENSSH PRIVATE KEY-----\nls";
        let got = hidden_lines(key, false);
        assert!(got[0].is_empty());
        assert_eq!(got[1], vec!["b3BlbnNzaC1rZXktdjEAAAAA"]);
        assert_eq!(got[2], vec!["AAAEbm9uZQAAAAAAAAAB"]);
        assert!(got[3].is_empty() && got[4].is_empty());
    }

    #[test]
    fn private_key_without_its_beginning() {
        let row = "MIIEpAIBAAKCAQEA7bq1kz0T9w3v/n2m+Xc8dPqLrS5tUvWxYz0123456789abcd";
        let text = format!("$ tail -4 clave.pem\n{row}\n│ 12 │ {row} │\nAb9=\n-----END RSA PRIVATE KEY-----\nlisto");
        let got = hidden_lines(&text, false);
        assert_eq!(got[1..4], [vec![row], vec![row], vec!["Ab9="]]);
        assert!(got[0].is_empty() && got[4].is_empty() && got[5].is_empty());
        // A certificate is not secret, and normal text may precede a stray `END`.
        assert!(hidden_lines(&format!("{row}\n-----END CERTIFICATE-----"), false)[0].is_empty());
        let text = "942d864a3f8e2b1c arreglo de la clave\nfalta la linea\n-----END PRIVATE KEY-----";
        assert!(hidden_lines(text, false).iter().all(Vec::is_empty));
    }

    #[test]
    fn masks_strings() {
        assert_eq!(mask("export GITHUB_TOKEN=abc"), "export GITHUB_TOKEN=•••");
        assert_eq!(mask("git status"), "git status");
        assert!(matches!(mask("ls -la"), Cow::Borrowed(_)));
        let cmd =
            "curl -H 'Authorization: Bearer sk-proj-abcDEF1234567890abcdef GHIJ0123klmnop' https://midu.dev/a1b2c3d4";
        let got = mask_command(cmd);
        assert!(got.starts_with("curl -H 'Authorization: Bearer ••••") && !got.contains("GHIJ"), "{got}");
        assert!(got.ends_with(" https://midu.dev/a1b2c3d4"));
        assert_eq!(
            mask_command("gh --token abc1234 --repo midudev/midterm2"),
            "gh --token ••••••• --repo midudev/midterm2"
        );
        assert_eq!(mask_command("git show 942d864a3f 1a2b3c4d5e"), "git show 942d864a3f 1a2b3c4d5e");
        let pem = "a\n-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\nñ";
        assert_eq!(mask(pem), "a\n-----BEGIN PRIVATE KEY-----\n••••\n-----END PRIVATE KEY-----\nñ");
    }

    #[test]
    fn file_kinds() {
        assert_eq!(file_kind(".env"), FileKind::Env);
        assert_eq!(file_kind("app/.env.local"), FileKind::Env);
        assert_eq!(file_kind("~/.ssh/id_ed25519"), FileKind::Key);
        assert_eq!(file_kind("id_ed25519.pub"), FileKind::Plain);
        assert_eq!(file_kind("cert.pem"), FileKind::Key);
        assert_eq!(file_kind("main.rs"), FileKind::Plain);
    }

    #[test]
    fn grid_joins_wrapped_rows() {
        use crate::pane::{term_config, Dims};
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols: 20, rows: 4 }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        // Token does not fit on one row and wraps onto the next.
        p.advance(&mut t, b"key: ghp_0123456789abcdefghijABCDEFGHIJ\r\nok");
        let m = grid(&t);
        assert!(!m.hides(0, 4) && m.hides(0, 5) && m.hides(0, 19));
        assert!(m.hides(1, 0) && m.hides(1, 18) && !m.hides(1, 19));
        assert!(!m.hides(2, 0));
        assert_eq!(m.runs(), vec![(0, 5, 19), (1, 0, 18)]);
    }

    /// Renders `rows` line by line into a `cols`-wide screen (like a full-screen TUI)
    /// with masked cells replaced by `•`.
    fn screen(cols: usize, rows: &[&str]) -> Vec<String> {
        use crate::pane::{term_config, Dims};
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};
        let dims = Dims { cols, rows: rows.len() };
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &dims, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, rows.join("\r\n").as_bytes());
        let m = grid(&t);
        (0..rows.len())
            .map(|l| {
                let row = &t.grid()[Line(l as i32)];
                let cells = (0..cols).filter(|&c| !row[Column(c)].flags.contains(Flags::WIDE_CHAR_SPACER));
                let s: String = cells.map(|c| if m.hides(l, c) { '•' } else { row[Column(c)].c }).collect();
                s.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn keys_split_by_the_app_are_hidden_whole() {
        // A box: the right border marks where the line was split.
        let got = screen(
            40,
            &[
                "╭────────────────────────────╮",
                "│ usa sk-proj-abcDEF12345678 │",
                "│ 90abcdefGHIJklmnopQRSTuvwx │",
                "│ 12ab y sigue               │",
                "╰────────────────────────────╯",
            ],
        );
        assert_eq!(got[1], "│ usa •••••••••••••••••••••• │");
        assert_eq!(got[2], "│ •••••••••••••••••••••••••• │");
        assert_eq!(got[3], "│ •••• y sigue               │");
        assert_eq!(got[4], "╰────────────────────────────╯");

        // Top fragment is too short to recognize on its own.
        let got = screen(40, &["│ la clave es ghp_0123 │", "│ 456789abcdefghijABCD │", "│ EFGHIJ0123           │"]);
        assert_eq!(got, ["│ la clave es •••••••• │", "│ •••••••••••••••••••• │", "│ ••••••••••           │"]);

        // Borderless, with Claude Code margins, matched by name rather than format.
        let got = screen(40, &["  ⎿  export DEPLOY_TOKEN=abcd1234ef", "     gh5678", "     listo"]);
        assert_eq!(got, ["  ⎿  export DEPLOY_TOKEN=••••••••••", "     ••••••", "     listo"]);

        // Two columns (tmux): each continues in its own column.
        let got = screen(44, &["hola        │ ghp_0123456789abcdefghijABCDEF", "adios mundo │ GHIJ0123 fin"]);
        assert_eq!(got, ["hola        │ ••••••••••••••••••••••••••••••", "adios mundo │ •••••••• fin"]);

        // URL password preceded by wide characters.
        let got = screen(30, &["│ 日本 postgres://midu:p4ss │", "│ w0rd@db.example.com/app   │"]);
        assert!(got[1].starts_with("│ ••••@db.example.com"), "{got:?}");
    }

    #[test]
    fn keys_split_by_a_panel_without_borders_are_hidden_whole() {
        // Mid-screen panel distinguished only by background color; key is highlighted.
        let (main, panel, code, off) = ("\x1b[49m", "\x1b[48;5;236m", "\x1b[48;5;52m", "\x1b[0m");
        let got = screen(
            60,
            &[
                &format!("fn main() {{    {panel}  usa {code}sk-proj-abcDEF12345678{panel}  {main}  git status"),
                &format!("    hola();    {panel}  {code}90abcdefGHIJklmnopQRSTuvwx{panel}  {main}  limpio"),
                &format!("}}              {panel}  {code}12ab{panel} y sigue                {main}{off}"),
            ],
        );
        assert_eq!(got[0], "fn main() {      usa ••••••••••••••••••••••    git status");
        assert_eq!(got[1], "    hola();      ••••••••••••••••••••••••••    limpio");
        assert_eq!(got[2], "}                •••• y sigue");

        // Inside the panel, but the key ends well before its edge.
        let key = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
        let rows =
            [format!("x {panel} {key}            {off}"), format!("y {panel} {:<50} {off}", "942d864a3f8e2b1c0d9e")];
        assert_eq!(screen(60, &[&rows[0], &rows[1]])[1], "y  942d864a3f8e2b1c0d9e");
    }

    #[test]
    fn keys_split_in_columns_separated_by_spaces_are_hidden() {
        // No border or background: the continuation aligns with the column and looks like a key.
        let got = screen(
            60,
            &[
                "main.rs    usa sk-proj-abcDEF12345678    git status",
                "lib.rs     90abcdefGHIJklmnopQRSTuvwx    limpio",
                "           12ab y sigue",
            ],
        );
        assert_eq!(got[0], "main.rs    usa ••••••••••••••••••••••    git status");
        assert_eq!(got[1], "lib.rs     ••••••••••••••••••••••••••    limpio");
        assert_eq!(got[2], "           •••• y sigue");
        // Top fragment is not recognizable on its own.
        let got = screen(60, &["a      la clave es ghp_0123", "b      456789abcdefghijABCDEFGHIJ0123"]);
        assert_eq!(got[1], "b      456789abcdefghijABCDEFGHIJ0123", "no cabía en la columna de arriba");
        let got =
            screen(60, &["a      la clave es de ghp_0123", "b      456789abcdefghABCDEFGHI", "c      JKLMNOP0123"]);
        assert_eq!(got, ["a      la clave es de ••••••••", "b      •••••••••••••••••••••••", "c      •••••••••••"]);
        // A table: hashes, dates, paths, and text below the key.
        let key = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
        for next in ["942d864a3f8e2b1c0d9e8f7a6b5c4d3e", "2027-01-01T10:20:30", "src/redact.rs", "Ninguna", "HOST_2"] {
            let rows = [format!("uno    {key}    ok"), format!("dos    {next:<38}    ok")];
            assert_eq!(screen(60, &[&rows[0], &rows[1]])[1], rows[1]);
        }
    }

    #[test]
    fn what_follows_a_key_is_not_hidden_without_a_split() {
        let key = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
        // Key ends well before the edge: the line below is unrelated.
        let log = format!("  {key}");
        let got = screen(80, &[&log, "  942d864a3f8e2b1c0d9e8f7a6b5c4d3e2f1a0b9c arreglo", "  src/redact.rs"]);
        assert_eq!(got[1..], ["  942d864a3f8e2b1c0d9e8f7a6b5c4d3e2f1a0b9c arreglo", "  src/redact.rs"]);
        // Ends right at the margin, but below is another field, quotes, a border, or a longer line.
        for next in [
            "  PORT: 3000",
            "  HOST=localhost",
            "  \"id\": 7",
            "╰─────────────╯",
            "  una/ruta/bastante/mas/larga/que/la/de/arriba",
        ] {
            let got = screen(48, &["", &format!("    {key}"), next]);
            assert_eq!(got[2], next);
        }
        // Normal output: with no indentation, the margin does not belong to an app.
        let got = screen(44, &[key, "942d864a3f8e2b1c0d9e8f7a6b5c4d3e2f1a0b9c"]);
        assert_eq!(got[1], "942d864a3f8e2b1c0d9e8f7a6b5c4d3e2f1a0b9c");
        // Prose, paths, and hashes reaching the border, with no key.
        let rows = [
            "│ extraordinariamente/largo/ruta/a │",
            "│ 942d864a3f8e2b1c0d9e8f7a6b5c4d3e │",
            "│ 2f1a0b9cabcdefabcdef0123456789ab │",
            "│ electroencefalografistas y mas   │",
        ];
        assert_eq!(screen(60, &rows), rows);
    }
}
