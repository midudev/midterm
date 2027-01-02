//! Full-text project content search (`⇧⌘G`): searches across non-ignored text files in the
//! active project using Midterm's `search::Needle` (literal, smart case, regex, whole word).
//! Selecting a hit opens that file directly at the matching line in Midterm's built-in editor.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{t, S};
use crate::layout::Rect;
use crate::renderer::L_TOP;
use crate::search::{Needle, SearchOptions};

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_HITS: usize = 200;
const MAX_FILES: usize = 50_000;
/// Characters shown of a line, and how many of them go before the match.
const SNIPPET: usize = 240;
const BEFORE: usize = 40;
/// Typing goes on for a moment: only the last query is searched.
const TYPING: Duration = Duration::from_millis(90);
const VISIBLE_ROWS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub rel: String,
    pub line: usize, // 1-based
    pub text: String,
}

pub enum Intent {
    None,
    Redraw,
    Close,
    Open(PathBuf, usize),
}

/// Receives the results of search number `u64`.
type Send = Arc<dyn Fn(u64, Vec<Hit>) + std::marker::Send + Sync>;

pub struct ProjectSearch {
    root: PathBuf,
    /// The project's files, listed once by the first search.
    files: Arc<OnceLock<Vec<String>>>,
    /// Number of the last search: the previous ones stop as soon as they see it has changed.
    current: Arc<AtomicU64>,
    searching: bool,
    send: Send,
    pub query: String,
    pub opts: SearchOptions,
    pub hits: Vec<Hit>,
    pub selected: usize,
    pub scroll: usize,
    pub hover: Option<usize>,
    pub opened: Instant,
    card_rect: Rect,
    row_rects: Vec<(usize, Rect)>,
    toggle_rects: [(u8, Rect); 3], // 0 = Case, 1 = WholeWord, 2 = Regex
}

impl ProjectSearch {
    pub fn new(root: PathBuf, send: impl Fn(u64, Vec<Hit>) + std::marker::Send + Sync + 'static) -> Self {
        Self {
            root,
            files: Default::default(),
            current: Default::default(),
            searching: false,
            send: Arc::new(send),
            query: String::new(),
            opts: SearchOptions::default(),
            hits: Vec::new(),
            selected: 0,
            scroll: 0,
            hover: None,
            opened: Instant::now(),
            card_rect: Rect::default(),
            row_rects: Vec::new(),
            toggle_rects: [(0, Rect::default()), (1, Rect::default()), (2, Rect::default())],
        }
    }

    pub fn type_text(&mut self, text: &str) {
        let clean = crate::input::one_line(text);
        if !clean.is_empty() {
            self.query.push_str(&clean);
            self.run_search();
        }
    }

    /// Searches on another thread: a large project takes a while. Until the results arrive
    /// (`loaded`), the previous ones stay.
    pub fn run_search(&mut self) {
        // Unique across dialogs: the results of a closed one may arrive in the next.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.current.store(id, Ordering::Relaxed);
        let Some(needle) = Needle::with(&self.query, self.opts) else {
            self.searching = false;
            self.show(Vec::new());
            return;
        };
        let (root, files, current, send) =
            (self.root.clone(), self.files.clone(), self.current.clone(), self.send.clone());
        let spawned = std::thread::Builder::new().name("project-search".into()).spawn(move || {
            std::thread::sleep(TYPING);
            let live = || current.load(Ordering::Relaxed) == id;
            if !live() {
                return;
            }
            let files = files.get_or_init(|| collect_files(&root));
            let hits = search_files(&root, files, &needle, &live);
            if live() {
                send(id, hits);
            }
        });
        self.searching = spawned.is_ok();
    }

    pub fn awaits(&self, id: u64) -> bool {
        self.current.load(Ordering::Relaxed) == id
    }

    pub fn loaded(&mut self, id: u64, hits: Vec<Hit>) {
        if self.awaits(id) {
            self.searching = false;
            self.show(hits);
        }
    }

    fn show(&mut self, hits: Vec<Hit>) {
        self.selected = 0;
        self.scroll = 0;
        self.hover = None;
        self.hits = hits;
    }

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => Intent::Close,
            Key::Named(NamedKey::Enter) => {
                if let Some(h) = self.hits.get(self.selected) {
                    Intent::Open(h.path.clone(), h.line)
                } else {
                    Intent::None
                }
            },
            Key::Named(NamedKey::ArrowDown) => {
                self.step(1);
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowUp) => {
                self.step(-1);
                Intent::Redraw
            },
            Key::Named(NamedKey::Backspace) => {
                if mods.super_key() || mods.alt_key() {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.run_search();
                Intent::Redraw
            },
            _ if mods.alt_key() && !mods.control_key() && !mods.super_key() => {
                use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                if let Key::Character(c) = ev.key_without_modifiers().as_ref() {
                    match c.to_ascii_lowercase().as_str() {
                        "c" => {
                            self.opts.case = !self.opts.case;
                            self.run_search();
                            return Intent::Redraw;
                        },
                        "w" => {
                            self.opts.word = !self.opts.word;
                            self.run_search();
                            return Intent::Redraw;
                        },
                        "r" => {
                            self.opts.regex = !self.opts.regex;
                            self.run_search();
                            return Intent::Redraw;
                        },
                        _ => {},
                    }
                }
                Intent::None
            },
            _ if mods.control_key() || mods.super_key() => Intent::None,
            _ => match ev.text.as_deref() {
                Some(s) if !s.is_empty() && !s.chars().any(char::is_control) => {
                    self.query.push_str(s);
                    self.run_search();
                    Intent::Redraw
                },
                _ => Intent::None,
            },
        }
    }

    fn step(&mut self, delta: i32) {
        if self.hits.is_empty() {
            return;
        }
        let n = self.hits.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + VISIBLE_ROWS {
            self.scroll = self.selected + 1 - VISIBLE_ROWS;
        }
    }

    pub fn scroll_by(&mut self, delta: i32) {
        let max = self.hits.len().saturating_sub(VISIBLE_ROWS);
        self.scroll = (self.scroll as i32 + delta).clamp(0, max as i32) as usize;
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        let next = self.row_rects.iter().find(|(_, r)| r.contains(x, y)).map(|&(i, _)| i);
        if next != self.hover {
            self.hover = next;
            true
        } else {
            false
        }
    }

    pub fn click(&mut self, x: f32, y: f32) -> Intent {
        for (id, r) in self.toggle_rects {
            if r.contains(x, y) {
                match id {
                    0 => {
                        self.opts.case = !self.opts.case;
                    },
                    1 => self.opts.word = !self.opts.word,
                    _ => self.opts.regex = !self.opts.regex,
                }
                self.run_search();
                return Intent::Redraw;
            }
        }
        if let Some(&(idx, _)) = self.row_rects.iter().find(|(_, r)| r.contains(x, y)) {
            if let Some(h) = self.hits.get(idx) {
                return Intent::Open(h.path.clone(), h.line);
            }
        }
        if !self.card_rect.contains(x, y) {
            return Intent::Close;
        }
        Intent::None
    }

    pub fn draw(&mut self, ctx: &mut Ctx, win_w: f32, win_h: f32, top: f32) {
        const UI: u8 = font::UI;
        const SMALL: u8 = font::UI | font::SMALL;
        const BOLD: u8 = font::UI | font::BOLD;
        let theme = ctx.theme;
        let sc = ctx.scale;
        let ui = ctx.fonts.cell(UI);
        let sm = ctx.fonts.cell(SMALL);

        let w = (640.0 * sc).min(win_w - 32.0 * sc).max(280.0 * sc).round();
        let x = ((win_w - w) / 2.0).round();
        let header_h = (ui.h * 2.4).round();
        let row_h = (ui.h * 1.9).round();
        let visible = self.hits.len().clamp(1, VISIBLE_ROWS);
        let h = (header_h + visible as f32 * row_h + 12.0 * sc).min(win_h - top - 24.0 * sc).round();
        let card = Rect::new(x, top, w, h);
        self.card_rect = card;
        self.row_rects.clear();

        let line = sc.round().max(1.0);
        let radius = (10.0 * sc).round();
        let bg = if theme.dark { theme.bg.mix(theme.fg, 0.06) } else { theme.bg };
        ctx.rounded(L_TOP, card, radius, theme.border);
        ctx.rounded(
            L_TOP,
            Rect::new(x + line, top + line, w - 2.0 * line, h - 2.0 * line),
            radius - line,
            Color([bg.0[0], bg.0[1], bg.0[2], 1.0]),
        );

        // Toggle pills on the right of the search header: Aa, ab, .*
        let pill_h = (header_h * 0.58).round();
        let py = (top + (header_h - pill_h) / 2.0).round();
        let mut px = x + w - (12.0 * sc).round();
        let toggles = [(2u8, ".*", self.opts.regex), (1u8, "ab", self.opts.word), (0u8, "Aa", self.opts.case)];
        for (id, label, active) in toggles {
            let pw = (ctx.text_width_in(label, SMALL) + 12.0 * sc).round();
            let pr = Rect::new(px - pw, py, pw, pill_h);
            self.toggle_rects[id as usize] = (id, pr);
            ctx.rounded(
                L_TOP,
                pr,
                (4.0 * sc).round(),
                if active { theme.accent.alpha(0.22) } else { theme.fg.alpha(0.06) },
            );
            ctx.text(
                L_TOP,
                pr.x + (6.0 * sc).round(),
                py + (pill_h - sm.h) / 2.0,
                label,
                if active { theme.accent } else { theme.muted },
                SMALL,
            );
            px -= pw + (4.0 * sc).round();
        }

        let qx = x + (14.0 * sc).round();
        let qty = top + (header_h - ui.h) / 2.0;
        let max_q_chars = ((px - qx - 10.0 * sc) / (ctx.fonts.cell_w * 0.9)).max(8.0) as usize;
        if self.query.is_empty() {
            let ph = truncate(t(S::ProjectSearchPlaceholder), max_q_chars);
            ctx.text(L_TOP, qx, qty, &ph, theme.muted, UI);
        } else {
            let q = ctx.tail(&self.query, px - qx - 10.0 * sc, UI);
            ctx.text(L_TOP, qx, qty, q, theme.fg, UI);
            let tw = ctx.text_width_in(q, UI);
            ctx.frame.rect(L_TOP, qx + tw + sc, top + (header_h - ui.h) / 2.0, (1.5 * sc).max(1.0), ui.h, theme.accent);
        }

        ctx.frame.rect(L_TOP, x + line, top + header_h, w - 2.0 * line, line, theme.border);

        let list_y = top + header_h + (4.0 * sc).round();
        if self.hits.is_empty() {
            if !self.query.is_empty() {
                let text = t(if self.searching { S::Searching } else { S::ProjectSearchNoResults });
                ctx.text(L_TOP, qx, list_y + (row_h - ui.h) / 2.0, text, theme.muted, UI);
            }
            return;
        }
        let max_rows = ((h - header_h - 8.0 * sc) / row_h).floor().max(1.0) as usize;
        for (k, idx) in (self.scroll..self.hits.len()).take(max_rows).enumerate() {
            let hit = &self.hits[idx];
            let ry = list_y + k as f32 * row_h;
            let rr = Rect::new(x + 6.0 * sc, ry, w - 12.0 * sc, row_h);
            self.row_rects.push((idx, rr));
            if idx == self.selected {
                ctx.rounded(L_TOP, rr, (5.0 * sc).round(), theme.accent.alpha(0.18));
            } else if self.hover == Some(idx) {
                ctx.rounded(L_TOP, rr, (5.0 * sc).round(), theme.accent.alpha(0.08));
            }
            let loc = format!("{}:{}", hit.rel, hit.line);
            let loc_w = (w * 0.42).min(ctx.text_width_in(&loc, BOLD) + 12.0 * sc);
            let loc_fit = ctx.fit(&loc, loc_w, BOLD);
            let ty = ry + (row_h - ui.h) / 2.0;
            ctx.text(L_TOP, qx, ty, &loc_fit, theme.accent, BOLD);
            let snip_x = qx + loc_w + 6.0 * sc;
            let snip_w = (x + w - 14.0 * sc - snip_x).max(20.0 * sc);
            let snip = ctx.fit(&hit.text, snip_w, SMALL);
            ctx.text(L_TOP, snip_x, ry + (row_h - sm.h) / 2.0, &snip, theme.fg.alpha(0.85), SMALL);
        }
    }
}

impl Drop for ProjectSearch {
    fn drop(&mut self) {
        self.current.store(0, Ordering::Relaxed);
    }
}

/// Lines of `files` (relative to `root`) that match, while `live`.
fn search_files(root: &Path, files: &[String], needle: &Needle, live: &dyn Fn() -> bool) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut bytes = Vec::new();
    for rel in files {
        if !live() {
            break;
        }
        let path = root.join(rel);
        // Checked before opening: opening a named pipe waits for someone to write.
        if !path.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES) {
            continue;
        }
        bytes.clear();
        let read = std::fs::File::open(&path).and_then(|f| f.take(MAX_FILE_BYTES).read_to_end(&mut bytes));
        // A NUL near the start: binary.
        if read.is_err() || bytes.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else { continue };
        for (i, line) in text.lines().enumerate() {
            let mut at = None;
            needle.each_in(line, &mut |m| {
                at = Some(m.start);
                false
            });
            if let Some(at) = at {
                hits.push(Hit { path: path.clone(), rel: rel.clone(), line: i + 1, text: snippet(line, at) });
                if hits.len() >= MAX_HITS {
                    return hits;
                }
            }
        }
    }
    hits
}

/// The part of `line` around byte `at`: a minified file is a single line.
fn snippet(line: &str, at: usize) -> String {
    let skipped = line[..at].chars().count().saturating_sub(BEFORE);
    let mark = if skipped > 0 { "…" } else { "" };
    let text: String = line.chars().skip(skipped).take(SNIPPET).collect();
    format!("{mark}{}", text.trim())
}

fn collect_files(root: &Path) -> Vec<String> {
    // Prefer git's index + untracked non-ignored files when inside a repo.
    if crate::filetree::is_repo(root) {
        if let Ok(out) = crate::diff::git(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]) {
            let mut v = Vec::new();
            for rec in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
                if let Ok(s) = std::str::from_utf8(rec) {
                    v.push(s.to_string());
                    if v.len() >= MAX_FILES {
                        break;
                    }
                }
            }
            if !v.is_empty() {
                return v;
            }
        }
    }
    // Fallback walk skipping hidden/dependency folders.
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "dist" | "build") {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                    if out.len() >= MAX_FILES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(dir: &Path, query: &str, opts: SearchOptions) -> Vec<(String, usize)> {
        let needle = Needle::with(query, opts).unwrap();
        let mut files = collect_files(dir);
        crate::sort::ascending(&mut files);
        search_files(dir, &files, &needle, &|| true).into_iter().map(|h| (h.rel, h.line)).collect()
    }

    #[test]
    fn finds_lines_in_the_projects_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::write(dir.join("node_modules/x.js"), "hello_world").unwrap();
        std::fs::write(dir.join("a.rs"), "fn hello_world() {}\nlet count = 42;\n").unwrap();
        std::fs::write(dir.join("b.txt"), "another line\nerror_99 here\n").unwrap();
        std::fs::write(dir.join("c.bin"), b"hello_world\0").unwrap();
        assert_eq!(found(dir, "hello_world", SearchOptions::default()), [("a.rs".into(), 1)]);
        let regex = SearchOptions { regex: true, ..Default::default() };
        assert_eq!(found(dir, r"_\d+", regex), [("b.txt".into(), 2)]);
    }

    #[test]
    fn a_minified_line_is_cut_around_the_match() {
        let line = format!("{}aguja{}", "ñ".repeat(5000), "x".repeat(5000));
        let text = snippet(&line, line.find("aguja").unwrap());
        assert!(text.starts_with("…ñ") && text.contains("ñaguja"), "{text}");
        assert_eq!(text.chars().count(), SNIPPET + 1);
        assert_eq!(snippet("    let a = 1;", 8), "let a = 1;");
    }

    #[test]
    fn only_the_last_search_answers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a"), "uno\ndos\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut search = ProjectSearch::new(tmp.path().into(), move |id, hits| tx.send((id, hits)).unwrap());
        for q in ["u", "un", "dos"] {
            search.query = q.into();
            search.run_search();
        }
        let (id, hits) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        search.loaded(id, hits);
        assert_eq!(search.hits.iter().map(|h| h.line).collect::<Vec<_>>(), [2]);
        search.loaded(id + 1, Vec::new());
        assert_eq!(search.hits.len(), 1);
        drop(search);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
    }
}
