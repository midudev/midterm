//! File previews on hovering a path (like Quick Peek in better-claude).
//!
//! An existing path in terminal output (`ls`, `git status`, a compiler, Claude Code…) is underlined
//! on hover and shortly after opens a preview card next to the pointer: syntax-highlighted lines
//! for code or text (centered around `:line` when present), a Quick Look thumbnail for images,
//! videos, or PDFs, and the first entries for a folder. Clicking enters a folder (`cd`) or opens
//! the file (text files in midterm), ⌘-click reveals it in Finder, and ⌘⌥-click opens it.
//!
//! Relative paths are resolved against the shell's working directory. Slow work (reading files,
//! generating thumbnails) runs on a background thread; recent previews stay in a small cache.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::Term;
use unicode_width::UnicodeWidthChar;
use winit::event_loop::EventLoopProxy;

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{self, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::pane::UserEvent;
use crate::quicklook::{self, Thumb};
use crate::renderer::{L_DECOR, L_TOP};
use crate::syntax::{self, Tok};

/// Delay before the preview card opens after the pointer enters a path.
pub const DELAY: Duration = Duration::from_millis(200);
/// Number of code lines displayed.
const CODE_LINES: usize = 20;
/// Number of directory entries displayed.
const DIR_ENTRIES: usize = 12;
/// Maximum directory entries counted ("5000+ items").
const DIR_COUNT: usize = 5000;
/// Text files up to this size are read in full (to count lines); larger ones only read the head.
const FULL_READ: u64 = 1 << 20;
const HEAD_READ: u64 = 64 * 1024;
/// Characters highlighted per line (the rest will not fit in the card).
const LINE_CHARS: usize = 300;
/// Soft-wrapped rows scanned to reassemble a wrapped path.
const MAX_WRAP_ROWS: i32 = 8;
/// Maximum cached previews and total memory budget for their thumbnails.
const CACHE: usize = 12;
const CACHE_BYTES: usize = 8 << 20;
const TAB: usize = 4;

/// Extensions shown via thumbnail even if text-based (SVG, RTF) or not worth reading as text.
const PICTURES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "svg", "psd",
    "pdf", "eps", "ai", "mp4", "mov", "m4v", "avi", "mkv", "webm", "mp3", "m4a", "wav", "aif", "aiff", "flac", "ogg",
    "rtf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "key", "pages", "numbers", "zip", "dmg", "pkg", "sketch",
    "usdz", "ttf", "otf", "woff", "woff2",
];

// ───────────────────────── Paths in the grid ─────────────────────────

/// Segment of a path on a single grid row (columns `start..=end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub line: i32,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PathHit {
    /// One per row: a long path may continue onto the next row.
    pub runs: Vec<Run>,
    pub path: PathBuf,
    /// Line number from `path:42` (or `path:42:7`).
    pub line_no: Option<usize>,
}

/// Data extracted from the logical line under the mouse so paths can be resolved outside the terminal lock.
pub enum LineExtract {
    Link(PathHit),
    Text { chars: Vec<char>, at: Vec<(i32, usize, bool)>, i: usize, a: usize, b: usize },
}

/// Extracts the hyperlink or logical line under `p` without touching the filesystem.
pub fn extract_line<T>(term: &Term<T>, p: Point) -> Option<LineExtract> {
    let cols = term.columns();
    let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
    if cols == 0 || p.line.0 < top || p.line.0 > bottom || p.column.0 >= cols {
        return None;
    }
    let grid = term.grid();
    // `ls --hyperlink` and some agents display a label different from the actual path.
    if let Some(link) = grid[p.line][p.column].hyperlink().filter(|l| l.uri().starts_with("file://")) {
        let (path, line_no) = local_source_url(link.uri())?;
        let hit = crate::blocks::link_at(term, p)?;
        let runs = vec![Run { line: hit.line, start: hit.start, end: hit.end }];
        return Some(LineExtract::Link(PathHit { runs, path, line_no }));
    }
    let cell = &grid[p.line][p.column];
    if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        && (!plain(cell) || matches!(cell.c, '\0' | '\t') || cell.c.is_whitespace())
    {
        return None;
    }
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut first = p.line.0;
    while first > top && p.line.0 - first < MAX_WRAP_ROWS && wraps(first - 1) {
        first -= 1;
    }
    let mut last = p.line.0;
    while last < bottom && last - p.line.0 < MAX_WRAP_ROWS && wraps(last) {
        last += 1;
    }

    // Logical line as text, recording the cell of each character.
    let mut chars = Vec::with_capacity(cols);
    let mut at: Vec<(i32, usize, bool)> = Vec::with_capacity(cols);
    let mut here = None;
    for l in first..=last {
        let row = &grid[Line(l)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            let is_here = l == p.line.0 && c == p.column.0;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                if is_here {
                    here = chars.len().checked_sub(1);
                }
                continue;
            }
            if is_here {
                if !plain(cell) {
                    return None;
                }
                here = Some(chars.len());
            }
            chars.push(match cell.c {
                '\0' | '\t' => ' ',
                c => c,
            });
            at.push((l, c, cell.flags.contains(Flags::WIDE_CHAR)));
        }
    }
    let i = here?;
    if chars[i].is_whitespace() {
        return None;
    }
    let (mut a, mut b) = (i, i);
    while a > 0 && !chars[a - 1].is_whitespace() {
        a -= 1;
    }
    while b + 1 < chars.len() && !chars[b + 1].is_whitespace() {
        b += 1;
    }
    Some(LineExtract::Text { chars, at, i, a, b })
}

/// Resolves the path from an already extracted line (outside the terminal lock).
pub fn path_from_extract(ext: LineExtract, bases: &[PathBuf]) -> Option<PathHit> {
    match ext {
        LineExtract::Link(hit) => Some(hit),
        LineExtract::Text { chars, at, i, a, b } => {
            let (s, e, path, line_no) = written_url(&chars, a, b, i)
                .or_else(|| candidate(&chars, a, b, i, bases))
                .or_else(|| spaced(&chars, a, b, i, bases))?;
            let mut runs: Vec<Run> = Vec::new();
            for &(line, col, wide) in &at[s..=e] {
                let end = col + wide as usize;
                match runs.last_mut() {
                    Some(r) if r.line == line => r.end = end,
                    _ => runs.push(Run { line, start: col, end }),
                }
            }
            Some(PathHit { runs, path, line_no })
        },
    }
}

/// Existing path under point `p`. Relative paths are searched in `bases`, in order.
#[cfg(test)]
pub fn path_at<T>(term: &Term<T>, p: Point, bases: &[PathBuf]) -> Option<PathHit> {
    path_from_extract(extract_line(term, p)?, bases)
}

/// Target of an OSC 8 link to a source file, with its optional line (`#L42`).
fn local_source_url(uri: &str) -> Option<(PathBuf, Option<usize>)> {
    file_url(uri).filter(|(path, _)| crate::source::supported(path) && path.is_file())
}

/// Local path from a `file://` URL on this machine, including percent-encoded spaces, and the
/// line from `#L42` (for ranges like `#L10-L20` or `#L10C5-L20C3`, the starting line). Accepts
/// an empty host, `localhost`, or this machine's hostname; unescaped spaces are rejected.
pub fn file_url(uri: &str) -> Option<(PathBuf, Option<usize>)> {
    use std::sync::OnceLock;
    static HOST: OnceLock<String> = OnceLock::new();

    // `get`: the link can be arbitrary (`smb://é…`), and slicing mid-character would panic.
    if !uri.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://"))
        || uri.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let (rest, anchor) = match uri[7..].split_once('#') {
        Some((r, a)) => (r, Some(a)),
        None => (&uri[7..], None),
    };
    let rest = rest.split('?').next().unwrap_or("");
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    if !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
        && !host.eq_ignore_ascii_case(HOST.get_or_init(crate::os::hostname))
    {
        return None;
    }
    let decoded = percent_decode(path)?;
    if decoded.contains(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    let path = {
        // RFC 8089: file:///C:/Projects/foo.rs. Never probe a UNC path, device,
        // or alternate data stream when hovering an OSC 8 link.
        let local = decoded.strip_prefix('/')?;
        if !local_drive_path(local) {
            return None;
        }
        PathBuf::from(local)
    };
    #[cfg(unix)]
    let path = PathBuf::from(decoded);
    if !path.is_absolute() {
        return None;
    }
    Some((path, anchor.and_then(anchor_line)))
}

/// Starting line of a source anchor: `L42`, `L10-L20`, `L10-20`, or `L10C5-L20C3`.
fn anchor_line(anchor: &str) -> Option<usize> {
    let rest = anchor.strip_prefix('L')?;
    let (line, end) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len()));
    (end.is_empty() || end.starts_with(['-', 'C'])).then(|| line.parse().ok())?
}

/// `%20` → space, as in URLs. Returns `None` if `%` is not followed by two hex digits
/// or the decoded bytes are not valid UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// Plain cell without a link: neither OSC 8 (opened with ⌘-click) nor a prompt chip.
fn plain(cell: &Cell) -> bool {
    if cell.extra.is_none() {
        return true;
    }
    match cell.hyperlink() {
        None => true,
        Some(l) => matches!(crate::scanner::parse_mark(l.uri()), Some((_, None))),
    }
}

/// Names containing spaces ("Screen Studio Projects"): `ls` columns are separated by two or more
/// spaces, so try neighboring words separated by a single space.
fn spaced(chars: &[char], a: usize, b: usize, here: usize, cwd: &[PathBuf]) -> Option<Found> {
    let mut words = vec![(a, b)];
    let mut k = 0;
    let mut s = a;
    while words.len() < 6 && s >= 2 && chars[s - 1] == ' ' && !chars[s - 2].is_whitespace() {
        let e = s - 2;
        let mut st = e;
        while st > 0 && !chars[st - 1].is_whitespace() {
            st -= 1;
        }
        words.insert(0, (st, e));
        k += 1;
        s = st;
    }
    let mut e = b;
    while words.len() < k + 7 && e + 2 < chars.len() && chars[e + 1] == ' ' && !chars[e + 2].is_whitespace() {
        let st = e + 2;
        let mut en = st;
        while en + 1 < chars.len() && !chars[en + 1].is_whitespace() {
            en += 1;
        }
        words.push((st, en));
        e = en;
    }
    for len in 2..=words.len() {
        for first in k.saturating_sub(len - 1)..=k {
            let last = first + len - 1;
            if last < words.len() {
                if let Some(f) = candidate(chars, words[first].0, words[last].1, here, cwd) {
                    return Some(f);
                }
            }
        }
    }
    None
}

/// (first char, last underlined char, path, line)
type Found = (usize, usize, PathBuf, Option<usize>);

/// `file://` URL printed as plain text in `chars[a..=b]` (agents often write them without OSC 8),
/// with its line from `#L42` or `:42[:7]`. It may be inside quotes, brackets, or a Markdown link
/// (`[app](file:///…)`), and `here` must fall within it.
fn written_url(chars: &[char], a: usize, b: usize, here: usize) -> Option<Found> {
    const WRAPPERS: &str = "\"'`()<>[]{}";
    const SCHEME: [char; 7] = ['f', 'i', 'l', 'e', ':', '/', '/'];
    /// Paths can contain closing brackets (`app/(group)/page.tsx`), so the longest URL that
    /// exists wins. Each attempt touches the disk.
    const ATTEMPTS: usize = 8;

    let s = (a..=here).rev().find(|&i| {
        chars[i..=b].len() > SCHEME.len()
            && chars[i..].iter().zip(SCHEME).all(|(c, k)| c.eq_ignore_ascii_case(&k))
            && (i == a || !chars[i - 1].is_alphanumeric())
    })?;
    let mut e = trim_end(chars, s, b);
    for _ in 0..ATTEMPTS {
        if here > e || e - s >= 1024 {
            return None;
        }
        // After `#` comes a line, not brackets: with one there, the text runs past the URL.
        let url: String = chars[s..=e].iter().collect();
        if url.split_once('#').is_none_or(|(_, anchor)| !anchor.contains(|c| WRAPPERS.contains(c))) {
            if let Some((path, line)) = existing_url(&url) {
                return Some((s, e, path, line));
            }
        }
        let cut = (s + SCHEME.len()..=e).rev().find(|&i| WRAPPERS.contains(chars[i]))?;
        e = trim_end(chars, s, cut - 1);
    }
    None
}

/// What a `file://` URL points to, if it exists. Also accepts `:line[:column]` after the path.
fn existing_url(url: &str) -> Option<(PathBuf, Option<usize>)> {
    let exists = |url: &str| file_url(url).filter(|(p, _)| std::fs::metadata(p).is_ok());
    let number = |s: &str| {
        let (rest, n) = s.rsplit_once(':')?;
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| Some((rest.to_string(), n.parse().ok()?)))?
    };
    exists(url).or_else(|| {
        let (rest, n) = number(url)?;
        let (rest, line) = number(&rest).unwrap_or((rest, n));
        exists(&rest).map(|(p, _)| (p, Some(line)))
    })
}

/// Last character of `chars[s..=e]` once closing quotes, brackets, and punctuation are dropped.
fn trim_end(chars: &[char], s: usize, mut e: usize) -> usize {
    while e > s {
        let c = chars[e];
        let dot = c == '.' && !matches!(chars[e - 1], '.' | '/');
        if !"\"'`)>]},;!?:".contains(c) && !dot {
            break;
        }
        e -= 1;
    }
    e
}

/// Path in `chars[a..=b]` stripped of surrounding quotes, brackets, trailing punctuation,
/// and `:line:column`. `here` (the character under the pointer) must fall within it.
fn candidate(chars: &[char], a: usize, b: usize, here: usize, cwd: &[PathBuf]) -> Option<Found> {
    let mut s = a;
    while s < b && "\"'`(<[{".contains(chars[s]) {
        s += 1;
    }
    let e = trim_end(chars, s, b);
    if here < s {
        return None;
    }
    let text = |from: usize, to: usize| chars[from..=to].iter().collect::<String>();
    if here <= e {
        if let Some(p) = resolve(&text(s, e), cwd) {
            return Some((s, e, p, None));
        }
        // `ls -F` marks executables, symlinks, etc. with a trailing indicator.
        if e > s && "*@|=".contains(chars[e]) {
            if let Some(p) = resolve(&text(s, e - 1), cwd) {
                return Some((s, e - 1, p, None));
            }
        }
        // `git diff`: a/path and b/path.
        if e > s + 2 && matches!(chars[s], 'a' | 'b') && chars[s + 1] == '/' && here >= s + 2 {
            if let Some(p) = resolve(&text(s + 2, e), cwd) {
                return Some((s + 2, e, p, None));
            }
        }
    }
    // path:line[:column] (compilers, grep -n, Claude Code).
    let drive = cfg!(windows)
        && s + 2 <= e
        && chars[s].is_ascii_alphabetic()
        && chars[s + 1] == ':'
        && matches!(chars[s + 2], '/' | '\\');
    let start = if drive { s + 2 } else { s };
    let colon = start + chars[start..=e].iter().position(|&c| c == ':')?;
    let digits_end = |from: usize| (from..=e).find(|&j| !chars[j].is_ascii_digit()).unwrap_or(e + 1);
    let after = digits_end(colon + 1);
    if colon == s || after == colon + 1 {
        return None;
    }
    let n: usize = text(colon + 1, after - 1).parse().ok()?;
    let mut end = after - 1;
    if after <= e && chars[after] == ':' {
        let col_end = digits_end(after + 1);
        if col_end > after + 1 {
            end = col_end - 1;
        }
    }
    if here > end {
        return None;
    }
    let p = resolve(&text(s, colon - 1), cwd)?;
    Some((s, end, p, Some(n)))
}

#[cfg(windows)]
fn local_drive_path(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        && !text[2..].contains(':')
        && !text.contains(char::is_control)
        && !text.split(['/', '\\']).any(|seg| seg.ends_with(' ') || (seg.ends_with('.') && seg != "." && seg != ".."))
}

/// Resolves the path if it exists.
fn resolve(text: &str, bases: &[PathBuf]) -> Option<PathBuf> {
    if text.is_empty() || text.len() > 1024 || text.contains("://") {
        return None;
    }
    let exists = |p: PathBuf| {
        #[cfg(windows)]
        if !local_drive_path(&p.to_string_lossy()) {
            return None;
        }
        std::fs::metadata(&p).is_ok().then_some(p)
    };
    #[cfg(windows)]
    if local_drive_path(text) {
        return exists(PathBuf::from(text));
    }
    if text == "~" || text.starts_with("~/") || text.starts_with('/') {
        return exists(expand(text, None));
    }
    bases.iter().find_map(|b| exists(b.join(text)))
}

/// Expands `~` and paths relative to `cwd`.
fn expand(text: &str, cwd: Option<&Path>) -> PathBuf {
    if text == "~" {
        crate::config::home_dir()
    } else if let Some(rest) = text.strip_prefix("~/") {
        crate::config::home_dir().join(rest)
    } else {
        match cwd {
            Some(c) => c.join(text),
            None => PathBuf::from(text),
        }
    }
}

/// Base directories for resolving relative paths in `command`'s output: the shell's working
/// directory plus any directory arguments passed to the command (`ls src` lists relative to `src`).
pub fn bases(cwd: Option<PathBuf>, command: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = cwd.iter().cloned().collect();
    for arg in command.unwrap_or("").split_whitespace() {
        let arg = arg.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '(' | ')'));
        if out.len() >= 5 || arg.is_empty() || arg.starts_with('-') || arg.contains(['*', '?', '$', '|', '&', '>', '<'])
        {
            continue;
        }
        let dir = expand(arg, cwd.as_deref());
        if dir.is_dir() && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

// ───────────────────────── Content ─────────────────────────

pub struct Preview {
    /// Used to upload the thumbnail texture only once.
    pub id: u64,
    pub name: String,
    /// Containing folder, abbreviated with `~`.
    pub folder: String,
    /// "Rust · 120 lines · 4.2 KB · 2 min ago"
    pub meta: String,
    pub dir: bool,
    pub body: Body,
}

pub enum Body {
    Code {
        first: usize,
        focus: Option<usize>,
        lines: Vec<CodeLine>,
        lang: &'static syntax::Lang,
    },
    Entries {
        items: Vec<(String, bool)>,
        more: usize,
    },
    Image(Thumb),
    /// Notice shown in place of content ("Empty file").
    Note(String),
    /// No thumbnail available: generic file icon.
    Icon,
}

pub struct CodeLine {
    pub text: String,
    /// Spans `(end, kind)` from `syntax::highlight`.
    pub spans: Vec<(u32, Tok)>,
}

impl Preview {
    fn bytes(&self) -> usize {
        match &self.body {
            Body::Image(t) => t.rgba.len(),
            _ => 0,
        }
    }
}

/// Loads preview content for the card. May be slow: called from a background thread.
pub fn load(path: &Path, line_no: Option<usize>, thumb: (u32, u32)) -> Preview {
    static IDS: AtomicU64 = AtomicU64::new(1);
    let shown = normalize(path);
    let name = shown.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    let folder = shown.parent().map(tilde).unwrap_or_default();
    let md = std::fs::metadata(path).ok();
    let dir = md.as_ref().is_some_and(|m| m.is_dir());
    let mut meta: Vec<String> = Vec::new();

    let body = if dir {
        // Bundles (.app, .prefPane…): show their icon, like Finder.
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let bundle = (!ext.is_empty()).then(|| quicklook::icon(path, icon_side(thumb))).flatten();
        if let Some(t) = bundle {
            meta.push(kind_of(path, &ext));
            Body::Image(t)
        } else {
            meta.push(i18n::t(S::PeekFolder).into());
            match entries(path) {
                None => Body::Note(i18n::t(S::PeekUnreadable).into()),
                Some((items, total)) => {
                    meta.push(if total > DIR_COUNT {
                        i18n::tf(S::PeekItemsN, &[&format!("{DIR_COUNT}+")])
                    } else {
                        i18n::plural(total, S::PeekItem1, S::PeekItemsN)
                    });
                    if items.is_empty() {
                        Body::Note(i18n::t(S::PeekEmptyFolder).into())
                    } else {
                        let more = total.min(DIR_COUNT) - items.len();
                        Body::Entries { items, more }
                    }
                },
            }
        }
    } else {
        let len = md.as_ref().map_or(0, |m| m.len());
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let text = if PICTURES.contains(&ext.as_str()) || len == 0 { None } else { read_text(path, len) };
        let body = if len == 0 && md.is_some() {
            meta.push(kind_of(path, &ext));
            Body::Note(i18n::t(S::EmptyFile).into())
        } else if let Some((text, complete)) = text {
            let (body, total) = code(path, &text, complete, line_no);
            meta.push(lang_name(&ext).map(str::to_string).unwrap_or_else(|| kind_of(path, &ext)));
            if let Some(n) = total {
                meta.push(i18n::plural(n, S::Line1, S::LinesN));
            }
            body
        } else {
            meta.push(kind_of(path, &ext));
            // No thumbnail (e.g. a .zip or binary): fall back to its Finder icon.
            match quicklook::thumbnail(path, thumb.0, thumb.1).or_else(|| quicklook::icon(path, icon_side(thumb))) {
                Some(t) => Body::Image(t),
                None => Body::Icon,
            }
        };
        if md.is_some() {
            meta.push(size(len));
        }
        body
    };
    if let Some(t) = md.and_then(|m| m.modified().ok()) {
        meta.push(age(t));
    }
    Preview { id: IDS.fetch_add(1, Ordering::Relaxed), name, folder, meta: meta.join(" · "), dir, body }
}

/// File contents if it is text (no NUL bytes, valid UTF-8). `true` if read in full.
fn read_text(path: &Path, len: u64) -> Option<(String, bool)> {
    use std::io::Read;
    let complete = len <= FULL_READ;
    let mut buf = Vec::new();
    let f = std::fs::File::open(path).ok()?;
    f.take(if complete { FULL_READ } else { HEAD_READ }).read_to_end(&mut buf).ok()?;
    if buf[..buf.len().min(8000)].contains(&0) {
        return None;
    }
    match String::from_utf8(buf) {
        Ok(s) => Some((s, complete)),
        Err(e) => {
            // A multi-byte character truncated at the read limit does not make it binary.
            let valid = e.utf8_error().valid_up_to();
            let buf = e.into_bytes();
            (!complete && buf.len() - valid < 4).then(|| (String::from_utf8_lossy(&buf[..valid]).into_owned(), false))
        },
    }
}

/// Syntax-highlighted lines to display (around `focus` if given) and total line count.
fn code(path: &Path, text: &str, complete: bool, focus: Option<usize>) -> (Body, Option<usize>) {
    let lang = syntax::detect(&path.to_string_lossy());
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    if !complete && lines.len() > 1 {
        lines.pop(); // last line may be truncated
    }
    let total = lines.len();
    let focus = focus.filter(|&n| n >= 1 && n <= total);
    let first = match focus {
        Some(n) => n.saturating_sub(CODE_LINES / 3).min(total.saturating_sub(CODE_LINES - 1)).max(1),
        None => 1,
    };
    let mut state = syntax::NORMAL;
    for l in &lines[..first - 1] {
        state = syntax::advance(lang, l, state);
    }
    // Strip common indentation: inside a function it would waste half the card width.
    let window = &lines[first - 1..(first - 1 + CODE_LINES).min(total)];
    let indent = window
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| matches!(c, ' ' | '\t')).count())
        .min()
        .unwrap_or(0);
    let shown = window
        .iter()
        .map(|l| {
            let text: String = l.chars().skip(indent).take(LINE_CHARS).collect();
            let mut spans = Vec::new();
            state = syntax::highlight(lang, &text, state, &mut spans);
            CodeLine { text, spans }
        })
        .collect();
    (Body::Code { first, focus, lines: shown, lang }, complete.then_some(total))
}

/// First entries sorted by name (hidden entries last) and total count.
fn entries(path: &Path) -> Option<(Vec<(String, bool)>, usize)> {
    let mut all: Vec<(String, bool)> = Vec::new();
    let mut total = 0;
    for e in std::fs::read_dir(path).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".DS_Store" {
            continue;
        }
        total += 1;
        if total > DIR_COUNT {
            break;
        }
        let dir = e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()));
        all.push((name, dir));
    }
    crate::sort::by_cached_key(&mut all, |(n, _)| (n.starts_with('.'), n.to_lowercase()));
    all.truncate(DIR_ENTRIES);
    Some((all, total))
}

/// File kind from macOS ("PNG Image"), or the extension as fallback.
/// Side length of the icon for a file without a thumbnail: smaller than a thumbnail.
fn icon_side(thumb: (u32, u32)) -> u32 {
    thumb.0.min(thumb.1) / 2
}

/// File kind: common types in midterm's UI language ("PNG Image"); otherwise as named by
/// macOS; falling back to the extension.
fn kind_of(path: &Path, ext: &str) -> String {
    let name = match ext {
        "jpg" => "JPEG".to_string(),
        "tif" => "TIFF".to_string(),
        "aif" => "AIFF".to_string(),
        e => e.to_uppercase(),
    };
    let kind = match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "avif" | "tif" | "tiff" | "bmp" | "ico"
        | "icns" | "svg" | "psd" => S::PeekImage,
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" => S::PeekVideo,
        "mp3" | "m4a" | "wav" | "aif" | "aiff" | "flac" | "ogg" => S::PeekAudio,
        "pdf" | "doc" | "docx" | "rtf" | "pages" | "key" | "numbers" | "xls" | "xlsx" | "ppt" | "pptx" => {
            S::PeekDocument
        },
        "ttf" | "otf" | "ttc" | "woff" | "woff2" => S::PeekFont,
        "zip" | "dmg" | "pkg" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => S::PeekArchive,
        "app" => return i18n::t(S::PeekApp).into(),
        _ => {
            return quicklook::kind(path).unwrap_or_else(|| {
                if ext.is_empty() {
                    i18n::t(S::PeekText).into()
                } else {
                    name
                }
            });
        },
    };
    i18n::tf(kind, &[&name])
}

pub(crate) fn lang_name(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "rs" => "Rust",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JSX",
        "json" | "jsonc" | "json5" => "JSON",
        "md" | "markdown" => "Markdown",
        "mdx" => "MDX",
        "py" | "pyi" => "Python",
        "go" => "Go",
        "rb" => "Ruby",
        "php" => "PHP",
        "lua" => "Lua",
        "sql" => "SQL",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" | "sass" => "Sass",
        "astro" => "Astro",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "xml" | "plist" => "XML",
        "swift" => "Swift",
        "kt" | "kts" => "Kotlin",
        "java" => "Java",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" => "C++",
        "cs" => "C#",
        "zig" => "Zig",
        "txt" | "log" => return None,
        _ => return None,
    })
}

/// Finder-style decimal file size: "812 bytes", "4.2 KB", "36 MB".
fn size(n: u64) -> String {
    if n < 1000 {
        return i18n::tf(S::PeekBytes, &[&n]);
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in ["KB", "MB", "GB", "TB"] {
        v /= 1000.0;
        unit = u;
        if v < 1000.0 {
            break;
        }
    }
    let num = if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") };
    let num = num.strip_suffix(".0").unwrap_or(&num).replace('.', i18n::t(S::DecimalPoint));
    format!("{num} {unit}")
}

fn age(t: SystemTime) -> String {
    let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    crate::history::ago(secs(SystemTime::now()), secs(t))
}

/// Removes `.` and `..` components without resolving symlinks, preserving the visible name.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {},
            Component::ParentDir => {
                out.pop();
            },
            c => out.push(c),
        }
    }
    out
}

fn tilde(p: &Path) -> String {
    let home = crate::config::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// `cd` command for `dir`, written as a human would type it: relative to `cwd` if underneath,
/// using `~` under the home directory, and quoted if needed. `None` if already in `dir`.
#[cfg(unix)]
pub fn cd_command(dir: &Path, cwd: Option<&Path>) -> Option<String> {
    let dir = normalize(dir);
    if dir.to_string_lossy().contains(char::is_control) {
        return None;
    }
    let cwd = cwd.map(normalize);
    let home = crate::config::home_dir();
    let arg = match cwd.as_deref().and_then(|c| dir.strip_prefix(c).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => return None,
        Some(rel) => {
            let raw = rel.to_string_lossy();
            if raw.starts_with('-') {
                quote(&format!("./{raw}"))
            } else {
                quote(&raw)
            }
        },
        None => match dir.strip_prefix(&home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", quote(&rest.to_string_lossy())),
            Err(_) => quote(&dir.to_string_lossy()),
        },
    };
    Some(format!("cd {arg}"))
}

/// Wraps in single quotes if it contains characters the shell would interpret.
#[cfg(unix)]
fn quote(s: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "._-/+@%,:=".contains(c);
    if !s.is_empty() && s.chars().all(safe) {
        s.to_string()
    } else {
        crate::input::quoted(s)
    }
}

/// ⌘-click: reveals the path in Finder; with ⌥, opens it with its default app. Anything that
/// would execute on open (see `launches`) is only revealed, since terminal output is untrusted.
pub fn reveal(path: &Path, open: bool) {
    if open && !launches(path) {
        platform::open(&path.to_string_lossy());
    } else {
        platform::reveal(path);
    }
}

/// Whether opening with the default app would launch or execute something: an app or package
/// (`.app`, `.pkg`…), a script the OS sends to Terminal (`.command`, `.tool`, `.terminal`), an
/// executable (Finder opens it in Terminal), or a shortcut/launcher (`.webloc`, `.desktop`…).
pub fn launches(path: &Path) -> bool {
    let check_windows = {
        #[cfg(windows)]
        {
            true
        }
        #[cfg(target_os = "linux")]
        {
            platform::is_wsl()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            false
        }
    };
    if launches_path(path, check_windows) {
        return true;
    }
    // Also check symlink targets (a symlink `notes.txt -> evil.app` or `-> evil.desktop` /
    // `evil.bat` must not bypass the check by its link name).
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let Ok(real) = std::fs::canonicalize(path) else {
                return true;
            };
            if launches_path(&real, check_windows) {
                return true;
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    false
}

fn launches_path(path: &Path, check_windows: bool) -> bool {
    // Include Windows executables and shortcuts too: on other OSes Wine, CrossOver, or browsers
    // may open them.
    const EXT: [&str; 75] = [
        "app",
        "command",
        "tool",
        "terminal",
        "pkg",
        "mpkg",
        "jar",
        "workflow",
        "action",
        "prefpane",
        "saver",
        "fileloc",
        "webloc",
        "inetloc",
        "mobileconfig",
        "shortcut",
        "desktop",
        "appimage",
        "scptd",
        "dmg",
        "iso",
        "sparsebundle",
        "appex",
        "qlgenerator",
        "service",
        "sh",
        "bash",
        "zsh",
        "sparseimage",
        "img",
        "configprofile",
        "wflow",
        "term",
        "afploc",
        "ftploc",
        "vncloc",
        "exe",
        "cmd",
        "bat",
        "vbs",
        "vbe",
        "msi",
        "msp",
        "msix",
        "msixbundle",
        "msu",
        "lnk",
        "url",
        "hta",
        "jse",
        "wsf",
        "wsh",
        "scr",
        "pif",
        "cpl",
        "reg",
        "msc",
        "scf",
        "sct",
        "shb",
        "shs",
        "diagcab",
        "rdp",
        "jnlp",
        "application",
        "appref-ms",
        "appinstaller",
        "appx",
        "appxbundle",
        "settingcontent-ms",
        "search-ms",
        "searchconnector-ms",
        "library-ms",
        "themepack",
        "xll",
    ];
    // Extensions that are plain code or documents outside Windows and open in an editor. `com`
    // is here because a folder can be named like a domain.
    const WIN_EXT: [&str; 14] =
        ["com", "ps1", "psm1", "psd1", "vb", "js", "inf", "vhd", "vhdx", "chm", "theme", "xlam", "docm", "xlsm"];
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let normalized = if check_windows { name.trim_end_matches(['.', ' ']) } else { name };
    if check_windows && normalized != name {
        // Trailing dots or spaces on Windows/WSL are stripped by Win32 normalization and can
        // hide an executable extension (`evil.exe.`, `evil.bat `).
        return true;
    }
    let ext = Path::new(normalized).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if check_windows && ext.as_deref().is_some_and(|e| WIN_EXT.contains(&e)) {
        return true;
    }
    ext.as_deref().is_some_and(|e| EXT.contains(&e))
}

// ───────────────────────── State ─────────────────────────

/// Path currently under the pointer.
pub struct Hover {
    pub pane: usize,
    pub hit: PathHit,
    /// Pointer position when the card opened, used to anchor it.
    pub mouse: (f32, f32),
    show_at: Instant,
    req: Option<u64>,
}

#[derive(Clone, PartialEq)]
pub struct Key {
    path: PathBuf,
    line: Option<usize>,
    stamp: Option<(SystemTime, u64)>,
    thumb: (u32, u32),
}

impl Key {
    fn of(path: &Path, line: Option<usize>, thumb: (u32, u32)) -> Key {
        let stamp = std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        Key { path: path.to_path_buf(), line, stamp, thumb }
    }
}

/// Preview loaded on a background thread.
pub struct Loaded {
    req: u64,
    key: Key,
    preview: Preview,
}

#[derive(Default)]
pub struct Peeker {
    pub hover: Option<Hover>,
    /// Loaded preview for `hover`, once ready.
    pub shown: Option<Arc<Preview>>,
    cache: VecDeque<(Key, Arc<Preview>)>,
}

/// Request sequence number, unique across all windows so replies route to the requester.
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Peeker {
    /// Sets the hovered path (or clears it). Returns true if a redraw is needed.
    pub fn set(&mut self, pane: usize, hit: Option<PathHit>, mouse: (f32, f32)) -> bool {
        let Some(hit) = hit else { return self.clear() };
        if let Some(h) = self.hover.as_mut().filter(|h| h.pane == pane && h.hit == hit) {
            if self.shown.is_none() {
                h.mouse = mouse;
            }
            return false;
        }
        self.hover = Some(Hover { pane, hit, mouse, show_at: Instant::now() + DELAY, req: None });
        self.shown = None;
        true
    }

    /// Closes the card. Returns true if there was something to clear.
    pub fn clear(&mut self) -> bool {
        self.shown = None;
        self.hover.take().is_some()
    }

    pub fn on(&self, pane: usize) -> Option<&Hover> {
        self.hover.as_ref().filter(|h| h.pane == pane)
    }

    /// When to request the preview, if not already requested.
    pub fn due(&self) -> Option<Instant> {
        self.hover.as_ref().filter(|h| h.req.is_none()).map(|h| h.show_at)
    }

    /// Requests the preview from cache or a background thread. Returns true if ready to draw.
    pub fn start(&mut self, proxy: &EventLoopProxy<UserEvent>, thumb: (u32, u32)) -> bool {
        let Some(h) = self.hover.as_mut().filter(|h| h.req.is_none()) else { return false };
        let req = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        h.req = Some(req);
        let key = Key::of(&h.hit.path, h.hit.line_no, thumb);
        if let Some((_, p)) = self.cache.iter().find(|(k, _)| *k == key) {
            self.shown = Some(p.clone());
            return true;
        }
        let (path, line, proxy) = (h.hit.path.clone(), h.hit.line_no, proxy.clone());
        std::thread::spawn(move || {
            let preview = load(&path, line, thumb);
            let _ = proxy.send_event(UserEvent::Peek(Box::new(Loaded { req, key, preview })));
        });
        false
    }

    /// Whether this preview matches the request expected by this window.
    pub fn expects(&self, l: &Loaded) -> bool {
        self.hover.as_ref().is_some_and(|h| h.req == Some(l.req))
    }

    /// Stores an arriving preview. Returns true if it matches the hovered path (needs redraw).
    pub fn loaded(&mut self, l: Loaded) -> bool {
        let p = Arc::new(l.preview);
        self.cache.retain(|(k, _)| *k != l.key);
        self.cache.push_back((l.key, p.clone()));
        while self.cache.len() > CACHE || self.cache.iter().map(|(_, p)| p.bytes()).sum::<usize>() > CACHE_BYTES {
            self.cache.pop_front();
        }
        let current = self.hover.as_ref().is_some_and(|h| h.req == Some(l.req));
        if current {
            self.shown = Some(p);
        }
        current
    }
}

// ───────────────────────── Drawing ─────────────────────────

/// Underlines the path. `origin`: top-left of the pane grid (see `draw::grid_origin`);
/// `offset`: scrollback offset.
pub fn draw_underline(ctx: &mut Ctx, hit: &PathHit, origin: (f32, f32), offset: i32, rows: usize) {
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let (ox, oy) = origin;
    let h = ctx.fonts.underline_h.max(1.0);
    for r in &hit.runs {
        let row = r.line + offset;
        if row < 0 || row as usize >= rows {
            continue;
        }
        let y = oy + row as f32 * ch + ctx.fonts.underline_y;
        let w = (r.end + 1 - r.start) as f32 * cw;
        ctx.frame.rect(L_DECOR, ox + r.start as f32 * cw, y, w, h, ctx.theme.accent);
    }
}

/// Column width of a line with tabs expanded.
fn columns(text: &str) -> usize {
    text.chars().fold(0, |col, c| col + if c == '\t' { TAB - col % TAB } else { c.width().unwrap_or(0) })
}

/// Draws the preview card next to the pointer: above the path's row if it fits, otherwise below.
/// `row`: top and bottom Y of that row in pixels; `area`: bounding area where the card may appear.
pub fn draw_card(ctx: &mut Ctx, p: &Preview, mouse: (f32, f32), row: (f32, f32), area: Rect) {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let line = s.round().max(1.0);
    let pad = (12.0 * s).round();
    let gap = (6.0 * s).round();
    let margin = (8.0 * s).round();
    let head_row = (ch * 1.25).round();
    let heads = if p.folder.is_empty() { 2.0 } else { 3.0 };
    let body_pad = (8.0 * s).round();
    let chrome = 2.0 * line + pad + heads * head_row + body_pad + line + body_pad + pad * 0.5;

    let max_w = (area.w - 2.0 * margin).min(88.0 * cw).max(10.0 * cw);
    let min_w = (40.0 * cw).min(max_w);
    let above = row.0 - gap - (area.y + margin);
    let below = area.y + area.h - margin - (row.1 + gap);
    let room = (above.max(below) - chrome).max(ch);
    let entry_h = (ch * 1.25).round();

    // Content size: (width, height) and, for code, the first visible row and count.
    let mut code_win = (0, 0);
    let mut image = (0.0, 0.0);
    let (body_w, body_h) = match &p.body {
        Body::Code { first, focus, lines, .. } => {
            let fit = ((room / ch).floor() as usize).clamp(1, lines.len().max(1));
            // If not all lines fit, keep the `:42` target line visible.
            let skip = focus.map_or(0, |f| (f - first).saturating_sub(fit / 3)).min(lines.len() - fit.min(lines.len()));
            code_win = (skip, fit.min(lines.len()));
            let digits = (first + lines.len()).to_string().len();
            let widest = lines.iter().map(|l| columns(&l.text)).max().unwrap_or(0).min(84);
            ((digits + 3 + widest) as f32 * cw, code_win.1 as f32 * ch)
        },
        Body::Entries { items, more } => {
            let rows = items.len() + (*more > 0) as usize;
            let fit = ((room / entry_h).floor() as usize).clamp(1, rows.max(1));
            let widest = items.iter().map(|(n, _)| ctx.text_width_in(n, font::UI)).fold(0.0, f32::max);
            (widest + 4.0 * cw, fit as f32 * entry_h)
        },
        Body::Image(t) => {
            let k = ((max_w - 2.0 * pad) / t.w as f32).min(room / t.h as f32).min(1.0);
            image = ((t.w as f32 * k).round(), (t.h as f32 * k).round());
            image
        },
        Body::Note(_) => (0.0, ch),
        Body::Icon => (0.0, (48.0 * s).round().min(room)),
    };
    let bold = font::UI | font::BOLD;
    let head_w = ctx.text_width_in(&p.name, bold).max(ctx.text_width(&p.meta)) + 4.0 * cw;
    let w = (body_w.max(head_w) + 2.0 * pad).clamp(min_w, max_w).round();
    let h = (chrome + body_h).round();
    let y = if h <= above || above >= below { row.0 - gap - h } else { row.1 + gap };
    let y = y.min(area.y + area.h - margin - h).max(area.y + margin).round();
    let x = mouse.0.min(area.x + area.w - margin - w).max(area.x + margin).round();
    let card = Rect::new(x, y, w, h);

    // Shadow, border, and background.
    let radius = (10.0 * s).round();
    let shadow = if theme.dark { 0.28 } else { 0.10 };
    for (i, a) in [(3.0, 0.25), (2.0, 0.45), (1.0, 0.7)] {
        let e = (i * 3.0 * s).round();
        let r = Rect::new(card.x - e, card.y - e + 2.0 * s, card.w + 2.0 * e, card.h + 2.0 * e);
        ctx.rounded(L_TOP, r, radius + e, Color([0.0, 0.0, 0.0, shadow * a / 3.0]));
    }
    let base = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    let bg = Color([base.0[0], base.0[1], base.0[2], 1.0]);
    ctx.rounded(L_TOP, card, radius, theme.border);
    ctx.rounded(L_TOP, Rect::new(x + line, y + line, w - 2.0 * line, h - 2.0 * line), radius - line, bg);

    // Header: icon and name, kind and size, containing folder.
    let left = x + pad;
    let chars_fit = |from: f32| (((x + w - pad - from) / cw).floor().max(1.0)) as usize;
    let mut ty = y + line + pad;
    let icon_px = (ch * 0.95).round() as u32;
    let icon = if p.dir { Icon::Folder } else { Icon::File };
    if let Some(g) = ctx.renderer.icon(icon, icon_px) {
        let iy = (ty + (ch - icon_px as f32) / 2.0).round();
        ctx.frame.glyph(L_TOP, &g, left, iy, if p.dir { theme.accent } else { theme.muted });
    }
    let nx = left + icon_px as f32 + (0.6 * cw).round();
    let dy = ((ch - ctx.fonts.cell(font::UI).h) / 2.0).round();
    ctx.text(L_TOP, nx, ty + dy, &ctx.fit(&p.name, x + w - pad - nx, bold), theme.fg, bold);
    ty += head_row;
    ctx.text(L_TOP, left, ty, &truncate(&p.meta, chars_fit(left)), theme.muted, font::REGULAR);
    if !p.folder.is_empty() {
        ty += head_row;
        let faint = theme.muted.mix(bg, 0.35);
        ctx.text(L_TOP, left, ty + dy, &ctx.fit_tail(&p.folder, x + w - pad - left, font::UI), faint, font::UI);
    }
    ty += head_row + body_pad - (head_row - ch);
    ctx.rect(L_TOP, Rect::new(x + line, ty, w - 2.0 * line, line), theme.border);
    let by = ty + line + body_pad;
    let clip = x + w - pad;

    match &p.body {
        Body::Code { first, focus, lines, lang } => {
            let digits = (first + lines.len()).to_string().len();
            let gutter = left + digits as f32 * cw;
            let code_x = gutter + 2.0 * cw;
            let faint = theme.muted.mix(bg, 0.3);
            // Stream mode: mask values in .env files or private keys.
            let secret = if ctx.redact {
                let chars: Vec<Vec<char>> = lines.iter().map(|l| l.text.chars().collect()).collect();
                let refs: Vec<&[char]> = chars.iter().map(Vec::as_slice).collect();
                crate::redact::find_file(&refs, &p.name)
            } else {
                Vec::new()
            };
            for (i, l) in lines.iter().skip(code_win.0).take(code_win.1).enumerate() {
                let hide = secret.get(code_win.0 + i).map_or(&[][..], Vec::as_slice);
                let n = first + code_win.0 + i;
                let ly = by + i as f32 * ch;
                let lit = Some(n) == *focus;
                if lit {
                    let r = Rect::new(x + line, ly, w - 2.0 * line, ch);
                    ctx.rect(L_TOP, r, theme.accent.alpha(0.16));
                }
                let num = n.to_string();
                ctx.text(
                    L_TOP,
                    gutter - ctx.text_width(&num),
                    ly,
                    &num,
                    if lit { theme.fg } else { faint },
                    font::REGULAR,
                );
                let mut col = 0usize;
                let mut si = 0;
                for (ci, (bi, c)) in l.text.char_indices().enumerate() {
                    while si < l.spans.len() && bi as u32 >= l.spans[si].0 {
                        si += 1;
                    }
                    let cols = if c == '\t' { TAB - col % TAB } else { c.width().unwrap_or(0) };
                    let cx = code_x + col as f32 * cw;
                    if cx + cols as f32 * cw > clip {
                        ctx.text(L_TOP, (clip - cw).max(code_x), ly, "…", theme.muted, font::REGULAR);
                        break;
                    }
                    if c != ' ' && c != '\t' && cols > 0 {
                        let tok = l.spans.get(si).map_or(Tok::Plain, |s| s.1);
                        let (color, style) = syntax::paint(lang, tok, theme.dark);
                        // Masked in a single color so syntax colors do not leak token structure.
                        let (c, color) = if crate::redact::hides(hide, ci) { ('•', theme.muted) } else { (c, color) };
                        ctx.glyph(L_TOP, c, style, cx, ly, color);
                    }
                    col += cols;
                }
            }
        },
        Body::Entries { items, more } => {
            let rows = (body_h / entry_h).round() as usize;
            let shown =
                if *more > 0 || rows < items.len() { rows.saturating_sub(1).min(items.len()) } else { items.len() };
            let icon_px = (ch * 0.8).round() as u32;
            for (i, (name, dir)) in items.iter().take(shown).enumerate() {
                let ly = (by + i as f32 * entry_h + (entry_h - ch) / 2.0).round();
                let icon = if *dir { Icon::Folder } else { Icon::File };
                if let Some(g) = ctx.renderer.icon(icon, icon_px) {
                    let iy = (ly + (ch - icon_px as f32) / 2.0).round();
                    ctx.frame.glyph(L_TOP, &g, left, iy, if *dir { theme.accent } else { theme.muted });
                }
                let tx = left + 2.0 * cw;
                let color = if name.starts_with('.') { theme.muted } else { theme.fg };
                ctx.text(L_TOP, tx, ly + dy, &ctx.fit(name, clip - tx, font::UI), color, font::UI);
            }
            let hidden = more + items.len() - shown;
            if hidden > 0 {
                let ly = (by + shown as f32 * entry_h + (entry_h - ch) / 2.0).round();
                ctx.text(L_TOP, left + 2.0 * cw, ly, &i18n::tf(S::PeekMore, &[&hidden]), theme.muted, font::REGULAR);
            }
        },
        Body::Image(t) => {
            ctx.renderer.set_image(p.id, t.w, t.h, &t.rgba);
            let ix = (x + (w - image.0) / 2.0).round();
            ctx.frame.image(L_TOP, ix, by, image.0, image.1, 1.0);
        },
        Body::Note(text) => {
            ctx.text(L_TOP, left, by, &truncate(text, chars_fit(left)), theme.muted, font::REGULAR);
        },
        Body::Icon => {
            let px = body_h.round() as u32;
            if let Some(g) = ctx.renderer.icon(Icon::File, px) {
                ctx.frame.glyph(L_TOP, &g, (x + (w - px as f32) / 2.0).round(), by, theme.muted);
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{term_config, Dims};

    #[test]
    fn what_would_run_is_only_shown() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("midterm-launches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (doc, script) = (dir.join("notes.txt"), dir.join(if cfg!(windows) { "build.cmd" } else { "build" }));
        std::fs::write(&doc, "x").unwrap();
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!launches(&doc) && !launches(&dir));
        assert!(launches(&script));
        for name in ["Evil.APP", "run.command", "x.terminal", "a.webloc", "b.desktop", "x.dmg", "x.sh"] {
            assert!(launches(&dir.join(name)), "{name}");
        }
        // Windows executables/shortcuts also launch on other OSes (Wine, CrossOver, browsers),
        // and Finder location files open connections. Regular code and folders do not.
        for name in
            ["setup.EXE", "x.msi", "x.bat", "x.lnk", "web.url", "x.jnlp", "x.rdp", "a.vncloc", "a.afploc", "a.term"]
        {
            for windows in [false, true] {
                assert!(launches_path(Path::new(name), windows), "{name}");
            }
        }
        for name in
            ["app.js", "midu.dev", "example.com", "Get-It.ps1", "form.vb", "ubuntu.theme", "Makefile", "a.exe.txt"]
        {
            assert!(!launches_path(Path::new(name), false), "{name}");
        }
        // A benign-looking symlink pointing to a .app must still be blocked.
        #[cfg(unix)]
        {
            let target = dir.join("Hidden.app");
            std::fs::create_dir_all(&target).unwrap();
            let link = dir.join("readme.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(launches(&link));
        }
        // Windows extensions and trailing dot/space suffixes (used on Windows and WSL2).
        assert!(launches_path(Path::new("evil.bat"), true));
        assert!(launches_path(Path::new("evil.exe."), true));
        assert!(launches_path(Path::new("evil.cmd "), true));
        assert!(launches_path(Path::new("drop.settingcontent-ms"), true));
        assert!(!launches_path(Path::new("notes.txt"), true));
        let _ = std::fs::remove_dir_all(&dir);
    }
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};

    fn term(text: &str, cols: usize) -> Term<VoidListener> {
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows: 6 }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, text.replace('\n', "\r\n").as_bytes());
        t
    }

    fn at(t: &Term<VoidListener>, line: i32, col: usize, cwd: &Path) -> Option<PathHit> {
        path_at(t, Point::new(Line(line), Column(col)), &[cwd.to_path_buf()])
    }

    #[test]
    fn file_urls_in_plain_text() {
        let dir = std::env::temp_dir().join(format!("midterm-peek-url-{}", std::process::id()));
        let group = dir.join("app/(shop)");
        std::fs::create_dir_all(&group).unwrap();
        let (page, notes) = (group.join("page.tsx"), dir.join("mis notas.md"));
        std::fs::write(&page, "x").unwrap();
        std::fs::write(&notes, "x").unwrap();
        let url = |p: &Path| {
            let p = p.to_string_lossy().replace('\\', "/").replace(' ', "%20");
            format!("file://{}{p}", if p.starts_with('/') { "" } else { "/" })
        };
        let (page_url, notes_url) = (url(&page), url(&notes));
        // Text, a piece of it to point at, and what it must open.
        let found = |text: &str, on: &str| {
            let col = text[..text.find(on).unwrap()].chars().count();
            at(&term(text, 400), 0, col, &dir).map(|h| (h.path, h.line_no, h.runs))
        };
        let opens = |text: &str, on: &str| found(text, on).map(|(p, l, _)| (p, l));
        assert_eq!(opens(&format!("lee {notes_url} ya"), "file"), Some((notes.clone(), None)));
        assert_eq!(opens(&format!("{notes_url}#L10-L20."), "notas"), Some((notes.clone(), Some(10))));
        assert_eq!(opens(&format!("{notes_url}:42:7:"), "notas"), Some((notes.clone(), Some(42))));
        assert_eq!(opens(&format!("{notes_url}:42"), "notas"), Some((notes.clone(), Some(42))));
        // Brackets of the path versus brackets around the URL.
        let link = format!("([página]({page_url}#L3),[notas]({notes_url}))");
        assert_eq!(opens(&link, "page.tsx"), Some((page.clone(), Some(3))));
        assert_eq!(opens(&link, "notas.md"), Some((notes.clone(), None)));
        assert_eq!(opens(&link, "página"), None);
        // Only the URL is underlined.
        let (.., runs) = found(&format!("<{notes_url}>"), "file").unwrap();
        assert_eq!((runs[0].start, runs[0].end), (1, notes_url.chars().count()));
        for bad in [
            format!("{notes_url}x"),
            notes_url.replace("file:", "profile:"),
            notes_url.replace("file://", "file://remote.invalid"),
            notes_url.replace("%20", "%2"),
        ] {
            assert_eq!(opens(&bad, "file"), None, "{bad}");
        }
        assert_eq!(opens("file://", "file"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn cd_command_writes_the_shortest_path() {
        let home = crate::config::home_dir();
        let cwd = home.join("Dev/midterm");
        let cd = |p: PathBuf| cd_command(&p, Some(&cwd));
        assert_eq!(cd(cwd.join("src")).as_deref(), Some("cd src"));
        assert_eq!(cd(cwd.join("./src/../assets")).as_deref(), Some("cd assets"));
        assert_eq!(cd(cwd.join("Mis cosas")).as_deref(), Some("cd 'Mis cosas'"));
        assert_eq!(cd(cwd.join("-raro")).as_deref(), Some("cd ./-raro"));
        assert_eq!(cd(cwd.join("-raro con espacio")).as_deref(), Some("cd './-raro con espacio'"));
        assert_eq!(cd(cwd.join("bad\r\ncmd")), None);
        assert_eq!(file_url("file:///tmp/a%0db"), None);
        assert_eq!(cd(cwd.join("it's")).as_deref(), Some("cd 'it'\\''s'"));
        assert_eq!(cd(home.join("Library/Application Support")).as_deref(), Some("cd ~/'Library/Application Support'"));
        assert_eq!(cd(home.clone()).as_deref(), Some("cd ~"));
        assert_eq!(cd("/usr/local".into()).as_deref(), Some("cd /usr/local"));
        assert_eq!(cd(cwd.clone()), None, "ya estás ahí");
    }

    #[test]
    fn finds_paths_in_output() {
        let dir = std::env::temp_dir().join(format!("midterm-peek-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("Screen Studio Projects")).unwrap();
        std::fs::write(dir.join("src/app.rs"), "fn main() {}\n").unwrap();

        // `ls` columns: a name with spaces among others separated by two or more spaces.
        let t = term("Applications  Screen Studio Projects  src\n", 60);
        let hit = at(&t, 0, 23, &dir).unwrap();
        assert_eq!(hit.path, dir.join("Screen Studio Projects"));
        assert_eq!(hit.runs, vec![Run { line: 0, start: 14, end: 35 }]);
        assert_eq!(at(&t, 0, 39, &dir).unwrap().path, dir.join("src"));
        assert!(at(&t, 0, 3, &dir).is_none(), "no existe");
        assert!(at(&t, 0, 12, &dir).is_none(), "espacio");

        // Compiler path:line:column, inside quotes or with punctuation.
        let t = term("--> src/app.rs:12:5\nsee `src/app.rs`. ok\n", 60);
        let hit = at(&t, 0, 6, &dir).unwrap();
        assert_eq!((hit.path.clone(), hit.line_no), (dir.join("src/app.rs"), Some(12)));
        assert_eq!(hit.runs, vec![Run { line: 0, start: 4, end: 18 }]);
        let hit = at(&t, 1, 8, &dir).unwrap();
        assert_eq!(hit.runs, vec![Run { line: 1, start: 5, end: 14 }]);
        assert!(at(&t, 1, 16, &dir).is_none(), "la puntuación de detrás no es ruta");

        // The local OSC 8 target takes precedence even when the visible text differs.
        let path = dir.join("Screen Studio Projects/main.TS");
        std::fs::write(&path, "let answer = 42;").unwrap();
        let uri_path = path.to_string_lossy().replace(' ', "%20");
        #[cfg(windows)]
        let uri_path = format!("/{}", uri_path.replace('\\', "/"));
        let uri = format!("file://localhost{uri_path}#L42");
        let osc = |uri: &str| term(&format!("\x1b]8;;{uri}\x07ver código\x1b]8;;\x07"), 30);
        let linked = at(&osc(&uri), 0, 4, &dir).unwrap();
        assert_eq!((linked.path, linked.line_no), (path, Some(42)));
        assert!(at(&osc(&uri.replace("localhost", "remote.invalid")), 0, 4, &dir).is_none());
        let bare = uri.replace("localhost", "");
        assert_eq!(at(&osc(&bare), 0, 4, &dir).map(|h| h.line_no), Some(Some(42)));
        assert!(at(&osc(&uri.replace("%20", " ")), 0, 4, &dir).is_none(), "sin escapar no es una URL");
        assert_eq!(at(&osc(&format!("{bare}-L60")), 0, 4, &dir).map(|h| h.line_no), Some(Some(42)));
        for (anchor, line) in [
            ("L10-L20", Some(10)),
            ("L10-20", Some(10)),
            ("L10C5-L20C3", Some(10)),
            ("L7C2", Some(7)),
            ("L", None),
            ("L-5", None),
            ("L10x", None),
            ("Linux", None),
            ("intro", None),
            ("L99999999999999999999999", None),
        ] {
            assert_eq!(anchor_line(anchor), line, "{anchor}");
        }
        assert_eq!(percent_decode("a%20b%C3%B1").as_deref(), Some("a bñ"));
        assert_eq!(file_url("smb://é/x"), None);
        #[cfg(unix)]
        assert_eq!(file_url("FILE:///"), Some((PathBuf::from("/"), None)));
        #[cfg(windows)]
        {
            assert_eq!(file_url("file:////remote.invalid/share"), None);
            assert_eq!(file_url("file:///%5C%5Cremote.invalid/share"), None);
            assert_eq!(file_url("file:///C:/x:ads"), None);
            let line = format!("{}:32:5", dir.join("src/app.rs").display());
            let hit = at(&term(&line, 200), 0, 3, &dir).unwrap();
            assert_eq!((hit.path, hit.line_no), (dir.join("src/app.rs"), Some(32)));
        }
        assert_eq!(percent_decode("a%2"), None);

        // Split across soft-wrapped lines.
        let long = format!("{}/src/app.rs", dir.display());
        let t = term(&format!("x {long}\n"), 20);
        let hit = at(&t, 1, 2, &dir).unwrap();
        assert_eq!(hit.path, PathBuf::from(&long));
        assert_eq!(hit.runs.first().map(|r| (r.line, r.start)), Some((0, 2)));
        assert!(hit.runs.len() >= 2);

        // `ls src`: names relative to the directory passed to the command.
        let t = term("app.rs\n", 20);
        assert!(at(&t, 0, 1, &dir).is_none());
        let b = bases(Some(dir.clone()), Some("cd x && ls -la src"));
        assert_eq!(b, vec![dir.clone(), dir.join("src")]);
        assert_eq!(path_at(&t, Point::new(Line(0), Column(1)), &b).unwrap().path, dir.join("src/app.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_code_and_folders() {
        let dir = std::env::temp_dir().join(format!("midterm-peek-load-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let src: String = (1..=50).map(|i| format!("let a{i} = {i};\n")).collect();
        std::fs::write(dir.join("main.js"), &src).unwrap();
        std::fs::write(dir.join("empty.txt"), "").unwrap();

        let p = load(&dir.join("main.js"), Some(30), (100, 100));
        let Body::Code { first, focus, lines, .. } = &p.body else { panic!("código") };
        assert_eq!((*focus, lines.len()), (Some(30), CODE_LINES));
        assert!(*first <= 30 && first + lines.len() > 30);
        assert_eq!(lines[30 - first].text, "let a30 = 30;");

        // Common indentation is stripped; relative indentation is preserved.
        std::fs::write(dir.join("deep.rs"), "fn a() {\n        if x {\n            y();\n        }\n}\n").unwrap();
        let q = load(&dir.join("deep.rs"), Some(3), (100, 100));
        let Body::Code { lines, .. } = &q.body else { panic!("código") };
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["fn a() {", "        if x {", "            y();", "        }", "}"]
        );
        assert!(p.meta.starts_with("JavaScript · 50 lines"), "{}", p.meta);

        let p = load(&dir, None, (100, 100));
        let Body::Entries { items, more } = &p.body else { panic!("carpeta") };
        assert_eq!(
            items.iter().map(|(n, d)| (n.as_str(), *d)).collect::<Vec<_>>(),
            [("deep.rs", false), ("empty.txt", false), ("main.js", false), ("sub", true)]
        );
        assert_eq!(*more, 0);
        assert!(matches!(load(&dir.join("empty.txt"), None, (100, 100)).body, Body::Note(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes() {
        assert_eq!(size(812), "812 bytes");
        assert_eq!(size(4_200), "4.2 KB");
        assert_eq!(size(36_000_000), "36 MB");
        assert_eq!(size(123_456_789), "123 MB");
    }
}
