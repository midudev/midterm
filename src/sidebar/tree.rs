//! Sidebar file tree: displays the active pane's project directory (the repository root or,
//! outside a repo, the terminal's working directory), following pane and directory switches.
//! Data structures and background I/O live in `crate::filetree`.
//!
//! Each row shows its technology logo (or a generic icon) and git status: the filename colored
//! by its change with the diff status letter on the right (M, A, U, R), a dot on folders
//! containing changes, and dimmed ignored entries. When searching, shows matching files across
//! the entire project instead of the tree.
//!
//! Clicking a folder toggles it; clicking a file opens it in the viewer (⌘-click reveals it in
//! Finder). Dragging a row into a terminal inserts its path, just like dropping from Finder.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::config::Color;
use crate::diff::Status;
use crate::draw::Ctx;
use crate::fileicons::{self, Symbol};
use crate::filetree::{self, Entry, Git, Job, Loaded};
use crate::font;
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_TERM, L_TOP};
use crate::smart;

/// Refresh interval for expanded folders and git status while visible (backs off if slow; see
/// `Tree::loaded`).
const POLL: Duration = Duration::from_secs(3);
/// A background job that does not return within this window is considered lost.
const LOST: Duration = Duration::from_secs(30);
/// The search file list is re-fetched when searching if older than this.
const LIST_AGE: Duration = Duration::from_secs(10);
/// Pointer movement threshold while pressed before starting a drag (in points).
const DRAG_SLOP: f32 = 4.0;
/// Maximum number of search results.
const MAX_RESULTS: usize = 300;

static GEN: AtomicU64 = AtomicU64::new(1);

fn next_gen() -> u64 {
    GEN.fetch_add(1, Ordering::Relaxed)
}

/// Action requested by the file tree.
#[derive(Debug)]
pub(super) enum Act {
    None,
    Redraw,
    /// Re-read immediately (a folder was expanded and we need its git-ignored state).
    Sync,
    Open(PathBuf),
    Reveal(PathBuf),
    /// A row was dropped outside the sidebar.
    Drop(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    /// An unreadable folder; the row displays an error message.
    Error,
}

struct Row {
    path: PathBuf,
    depth: u16,
    kind: Kind,
    symbol: OnceCell<Option<Symbol>>,
}

impl Row {
    fn new(path: PathBuf, depth: u16, kind: Kind) -> Self {
        Self { path, depth, kind, symbol: OnceCell::new() }
    }

    fn icon(&self) -> EntryIcon {
        let folder = self.kind == Kind::Dir;
        let symbol = *self.symbol.get_or_init(|| fileicons::of(&self.path, folder));
        EntryIcon { folder, symbol }
    }
}

/// Mouse button pressed on a row, not yet released.
struct Press {
    icon: EntryIcon,
    path: PathBuf,
    at: (f32, f32),
    cmd: bool,
}

#[derive(Default)]
pub(super) struct Tree {
    /// Currently displayed root folder.
    root: Option<PathBuf>,
    dirs: HashMap<PathBuf, Result<Vec<Entry>, String>>,
    git: Option<Git>,
    /// Expanded folders (across all projects, so returning to one preserves state).
    expanded: HashSet<PathBuf>,
    /// In-flight refresh job (generation and start time) and whether to run again on completion.
    pending: Option<(u64, Instant)>,
    again: bool,
    /// Next scheduled poll deadline and current poll interval.
    due: Option<Instant>,
    poll: Duration,
    /// All relative file paths for search, and when they were collected.
    files: Option<(Vec<String>, Instant)>,
    listing: Option<(u64, Instant)>,
    rows: Vec<Row>,
    /// Whether `rows` must be rebuilt (and the query it was built for).
    stale: bool,
    built_for: String,
    selected: Option<PathBuf>,
    hover: Option<usize>,
    scroll: f32,
    /// Ensure the selected row is scrolled into view (after keyboard navigation).
    reveal: bool,
    body: Rect,
    /// Row height and vertical start offset (below the root header).
    row_h: f32,
    first_y: f32,
    content_h: f32,
    press: Option<Press>,
    /// Row currently being dragged and pointer position.
    drag: Option<(PathBuf, EntryIcon, f32, f32)>,
}

impl Tree {
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Returns `(path, is_dir)` for the tree row at `(x, y)`, or the project root if clicking
    /// empty space inside the file tree body.
    pub(super) fn item_at(&self, x: f32, y: f32) -> Option<(PathBuf, bool)> {
        if !self.body.contains(x, y) {
            return None;
        }
        if self.row_h > 0.0 && y >= self.first_y {
            let idx = ((y - self.first_y + self.scroll) / self.row_h).floor() as isize;
            if idx >= 0 {
                if let Some(row) = self.rows.get(idx as usize) {
                    return Some((row.path.clone(), row.kind == Kind::Dir));
                }
            }
        }
        self.root.clone().map(|r| (r, true))
    }

    /// Search query changed: scroll to top and clear selection.
    pub(super) fn reset(&mut self) {
        self.selected = None;
        self.scroll = 0.0;
        self.stale = true;
    }

    /// Returns true if waiting for this job's result.
    pub(super) fn expects(&self, gen: u64) -> bool {
        self.pending.is_some_and(|(g, _)| g == gen) || self.listing.is_some_and(|(g, _)| g == gen)
    }

    /// Next scheduled refresh time (used to schedule wakeups).
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Follows the active pane at `cwd`: switches the tree if it belongs to another project
    /// (reading its root immediately). Returns a refresh job when `force` is set (something may
    /// have changed: command finished, window refocused, etc.) or when the poll deadline is due.
    pub(super) fn sync(&mut self, cwd: Option<&Path>, force: bool, now: Instant) -> Option<Job> {
        let mut force = force;
        if let Some(cwd) = cwd {
            let root = filetree::project_root(cwd);
            if self.root.as_ref() != Some(&root) {
                self.switch_root(root);
                force = true;
            }
        }
        let root = self.root.clone()?;
        if self.pending.is_some_and(|(_, since)| now.duration_since(since) < LOST) {
            self.again |= force;
            return None;
        }
        if !force && self.due.is_some_and(|d| now < d) {
            return None;
        }
        let gen = next_gen();
        self.pending = Some((gen, now));
        self.again = false;
        self.due = None;
        let mut dirs = vec![root.clone()];
        dirs.extend(self.expanded.iter().filter(|d| self.shown_dir(&root, d)).cloned());
        Some(Job::Refresh { gen, root, dirs })
    }

    /// Returns true if `d` is an expanded folder under `root` whose ancestor folders are also
    /// expanded (i.e., currently visible).
    fn shown_dir(&self, root: &Path, d: &Path) -> bool {
        d != root
            && d.starts_with(root)
            && d.ancestors().skip(1).take_while(|a| *a != root).all(|a| self.expanded.contains(a))
    }

    fn switch_root(&mut self, root: PathBuf) {
        self.dirs.clear();
        self.git = None;
        self.files = None;
        self.listing = None;
        self.pending = None;
        self.again = false;
        self.due = None;
        self.hover = None;
        self.press = None;
        self.drag = None;
        self.reset();
        // Read visible directories immediately; git status arrives shortly after.
        let shown: Vec<PathBuf> = self.expanded.iter().filter(|d| self.shown_dir(&root, d)).cloned().collect();
        for d in std::iter::once(root.clone()).chain(shown) {
            let r = filetree::read_dir(&d);
            self.dirs.insert(d, r);
        }
        self.root = Some(root);
    }

    /// Handles a background result. Returns whether a redraw is needed and an optional follow-up
    /// job if a refresh was requested while this one was in flight.
    pub(super) fn loaded(&mut self, l: Loaded, now: Instant) -> (bool, Option<Job>) {
        match l {
            Loaded::Refresh(snap) => {
                let snap = *snap;
                if self.pending.map(|(g, _)| g) != Some(snap.gen) {
                    return (false, None);
                }
                self.pending = None;
                // Back off polling if expensive (e.g., a huge repo).
                self.poll = POLL.max(snap.took * 10);
                self.due = Some(now + self.poll);
                let mut changed = false;
                if self.root.as_ref() == Some(&snap.root) {
                    for (d, r) in snap.dirs {
                        if self.dirs.get(&d) != Some(&r) {
                            self.dirs.insert(d, r);
                            changed = true;
                        }
                    }
                    if self.git != snap.git {
                        self.git = snap.git;
                        changed = true;
                    }
                }
                self.stale |= changed;
                let again = std::mem::take(&mut self.again).then(|| self.sync(None, true, now)).flatten();
                (changed, again)
            },
            Loaded::List { gen, root, files } => {
                if self.listing.map(|(g, _)| g) != Some(gen) {
                    return (false, None);
                }
                self.listing = None;
                if self.root.as_ref() != Some(&root) {
                    return (false, None);
                }
                self.files = Some((files, now));
                self.stale = true;
                (true, None)
            },
        }
    }

    /// For search: requests the full file list if missing or stale.
    pub(super) fn list_job(&mut self, now: Instant) -> Option<Job> {
        let root = self.root.clone()?;
        if self.listing.is_some_and(|(_, since)| now.duration_since(since) < LOST) {
            return None;
        }
        if self.files.as_ref().is_some_and(|(_, at)| now.duration_since(*at) < LIST_AGE) {
            return None;
        }
        let gen = next_gen();
        self.listing = Some((gen, now));
        Some(Job::List { gen, root })
    }

    // ───────────────────────── Rows ─────────────────────────

    /// Rebuilds the row list if stale: either the expanded tree or matching files when searching.
    fn build(&mut self, query: &str) {
        if !self.stale && self.built_for == query {
            return;
        }
        self.stale = false;
        self.built_for = query.to_string();
        self.rows.clear();
        let Some(root) = self.root.clone() else { return };
        if !query.is_empty() {
            if let Some((files, _)) = &self.files {
                for i in filetree::search(files, query, MAX_RESULTS) {
                    self.rows.push(Row::new(root.join(&files[i]), 0, Kind::File));
                }
            }
            return;
        }
        let mut rows = std::mem::take(&mut self.rows);
        push_children(&mut rows, &self.dirs, &self.expanded, &root, 0);
        self.rows = rows;
    }

    fn rel(&self, path: &Path) -> String {
        self.root.as_deref().and_then(|r| filetree::rel(r, path)).unwrap_or_default()
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.path == path)
    }

    fn select(&mut self, i: usize) -> Act {
        if let Some(r) = self.rows.get(i) {
            self.selected = Some(r.path.clone());
            self.reveal = true;
        }
        Act::Redraw
    }

    /// Expands or collapses the folder at `path`.
    fn toggle(&mut self, path: &Path) -> Act {
        self.stale = true;
        if self.expanded.remove(path) {
            return Act::Redraw;
        }
        self.expanded.insert(path.to_path_buf());
        let r = filetree::read_dir(path);
        self.dirs.insert(path.to_path_buf(), r);
        Act::Sync
    }

    /// Whether any folder under the current root is expanded (for the fold-all button).
    pub(super) fn any_expanded(&self) -> bool {
        self.root.as_ref().is_some_and(|root| self.expanded.iter().any(|d| d.starts_with(root)))
    }

    pub(super) fn fold_all(&mut self) {
        if let Some(root) = &self.root {
            self.expanded.retain(|d| !d.starts_with(root));
        }
        self.stale = true;
        self.reveal = true;
    }

    // ───────────────────────── Keyboard ─────────────────────────

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState, query: &str) -> Act {
        if mods.control_key() || mods.alt_key() {
            return Act::None;
        }
        self.build(query);
        let n = self.rows.len();
        let cur = self.selected.as_deref().and_then(|p| self.index_of(p));
        let key = match &ev.logical_key {
            Key::Named(k) => Some(*k),
            _ => match ev.key_without_modifiers().as_ref() {
                Key::Character("j") => Some(NamedKey::ArrowDown),
                Key::Character("k") => Some(NamedKey::ArrowUp),
                Key::Character("l") => Some(NamedKey::ArrowRight),
                Key::Character("h") => Some(NamedKey::ArrowLeft),
                _ => None,
            },
        };
        let Some(key) = key else { return Act::None };
        if n == 0 {
            return Act::None;
        }
        match key {
            NamedKey::ArrowDown => self.select(cur.map_or(0, |i| (i + 1).min(n - 1))),
            NamedKey::ArrowUp => self.select(cur.map_or(n - 1, |i| i.saturating_sub(1))),
            NamedKey::Home => self.select(0),
            NamedKey::End => self.select(n - 1),
            NamedKey::PageDown => self.select(cur.map_or(0, |i| (i + 10).min(n - 1))),
            NamedKey::PageUp => self.select(cur.map_or(0, |i| i.saturating_sub(10))),
            // → expands the folder; if already expanded, moves to its first child.
            NamedKey::ArrowRight => {
                let Some(i) = cur else { return self.select(0) };
                let row = &self.rows[i];
                if row.kind != Kind::Dir {
                    return Act::None;
                }
                if self.expanded.contains(&row.path) {
                    let depth = row.depth;
                    return match self.rows.get(i + 1) {
                        Some(next) if next.depth > depth => self.select(i + 1),
                        _ => Act::None,
                    };
                }
                let path = row.path.clone();
                self.toggle(&path)
            },
            // ← collapses the folder; if already collapsed (or on a file), moves to its parent.
            NamedKey::ArrowLeft => {
                let Some(i) = cur else { return Act::None };
                let row = &self.rows[i];
                if row.kind == Kind::Dir && self.expanded.contains(&row.path) {
                    let path = row.path.clone();
                    return self.toggle(&path);
                }
                let depth = row.depth;
                match (0..i).rev().find(|&j| self.rows[j].depth < depth) {
                    Some(j) => self.select(j),
                    None => Act::None,
                }
            },
            NamedKey::Enter => {
                // When searching with no selection, activate the first match.
                let i = match cur {
                    Some(i) => i,
                    None if !query.is_empty() => 0,
                    None => return Act::None,
                };
                self.activate(i, false)
            },
            _ => Act::None,
        }
    }

    /// Handles a click (or ⏎) on row `i`: toggles a folder or opens a file (`cmd`: reveal in
    /// Finder).
    fn activate(&mut self, i: usize, cmd: bool) -> Act {
        let Some(row) = self.rows.get(i) else { return Act::None };
        let path = row.path.clone();
        self.selected = Some(path.clone());
        match (row.kind, cmd) {
            (_, true) => Act::Reveal(path),
            (Kind::Dir, false) => self.toggle(&path),
            (Kind::File, false) => Act::Open(path),
            (Kind::Error, false) => Act::Redraw,
        }
    }

    // ───────────────────────── Mouse ─────────────────────────

    fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.body.contains(x, y) || self.row_h <= 0.0 {
            return None;
        }
        let off = y - self.body.y + self.scroll - self.first_y;
        if off < 0.0 {
            return None;
        }
        let i = (off / self.row_h) as usize;
        (i < self.rows.len()).then_some(i)
    }

    pub(super) fn press(&mut self, x: f32, y: f32, cmd: bool) -> Act {
        self.drag = None;
        self.press = None;
        let Some(i) = self.row_at(x, y) else { return Act::Redraw };
        let path = self.rows[i].path.clone();
        self.selected = Some(path.clone());
        self.press = Some(Press { path, icon: self.rows[i].icon(), at: (x, y), cmd });
        Act::Redraw
    }

    /// Mouse button is still held on a row (may turn into a drag).
    pub(super) fn holding(&self) -> bool {
        self.press.is_some()
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Clears the pressed row without triggering an action (release never arrived).
    pub(super) fn cancel_press(&mut self) {
        self.press = None;
        self.drag = None;
    }

    /// Pointer moved while holding a row: starts dragging once past the slop threshold.
    /// Returns true if a redraw is needed.
    pub(super) fn drag_move(&mut self, x: f32, y: f32, scale: f32) -> bool {
        if let Some((_, _, dx, dy)) = self.drag.as_mut() {
            (*dx, *dy) = (x, y);
            return true;
        }
        let Some(p) = &self.press else { return false };
        let (ox, oy) = p.at;
        if (x - ox).hypot(y - oy) < DRAG_SLOP * scale {
            return false;
        }
        self.drag = Some((p.path.clone(), p.icon, x, y));
        self.hover = None;
        true
    }

    /// Mouse button released. `inside`: whether the cursor is over the sidebar.
    pub(super) fn release(&mut self, inside: bool) -> Act {
        let press = self.press.take();
        if let Some((path, ..)) = self.drag.take() {
            return if inside { Act::Redraw } else { Act::Drop(path) };
        }
        // Look up by path, since rows may have changed while held (e.g., from a refresh).
        match press.and_then(|p| Some((self.index_of(&p.path)?, p.cmd))) {
            Some((i, cmd)) => self.activate(i, cmd),
            None => Act::Redraw,
        }
    }

    pub(super) fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.row_at(x, y);
        let changed = hit != self.hover;
        self.hover = hit;
        (changed, if hit.is_some() { CursorIcon::Pointer } else { CursorIcon::Default })
    }

    pub(super) fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(super) fn wheel(&mut self, dy: f32) -> bool {
        let max = (self.content_h - self.body.h).max(0.0);
        let new = (self.scroll - dy).clamp(0.0, max);
        let moved = (new - self.scroll).abs() >= 0.5;
        self.scroll = new;
        moved
    }

    // ───────────────────────── Drawing ─────────────────────────

    /// Draws the tree in `body`. `focused`: the sidebar has keyboard focus (selected row uses the
    /// accent color). `open`: the file currently open in the viewer (highlighted).
    pub(super) fn draw(&mut self, ctx: &mut Ctx, body: Rect, focused: bool, query: &str, open: Option<&Path>) {
        self.body = body;
        if body.w <= 0.0 || body.h <= 0.0 {
            return;
        }
        let query = query.trim();
        self.build(query);
        let Some(root) = self.root.clone() else {
            self.content_h = 0.0;
            smart::center_text(ctx, body, t(S::SideNoFolder), Some(t(S::SideNoFolderDetail)));
            return;
        };
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let searching = !query.is_empty();
        self.row_h = (ui.h * 1.6).round();
        // Top header with folder name (and branch), matching group headers in the other lists.
        let head_h = if searching { (ch * 0.3).round() } else { (small.h + ch * 0.95).round() };
        self.first_y = head_h;
        self.content_h = head_h + self.rows.len() as f32 * self.row_h + (ch * 0.6).round();
        if self.selected.as_deref().is_some_and(|p| self.index_of(p).is_none()) {
            self.selected = None;
        }
        self.settle_scroll();

        let pad = (cw * 1.5).round();
        let inset = (cw * 0.6).round();
        let right = body.x + body.w - pad;
        let prev_clip = ctx.frame.intersect_clip([body.x, body.y, body.w, body.h]);

        if !searching {
            let y = (body.y - self.scroll).round();
            if y + head_h > body.y {
                let ty = (y + head_h - small.h - ch * 0.35).round();
                let mut end = right;
                if let Some(branch) = self.git.as_ref().map(|g| g.branch.as_str()).filter(|b| !b.is_empty()) {
                    let bw = ctx.text_width_in(branch, font::UI | font::SMALL);
                    let isz = (small.h * 0.8).round();
                    let room = right - body.x - pad - 8.0 * cw;
                    if bw + isz < room {
                        let bx = (right - bw).round();
                        ctx.text(L_TERM, bx, ty, branch, theme.muted, font::UI | font::SMALL);
                        if let Some(g) = ctx.renderer.icon(Icon::Branch, isz as u32) {
                            let iy = (ty + (small.h - isz) / 2.0).round();
                            ctx.frame.glyph(L_TERM, &g, (bx - isz - cw * 0.4).round(), iy, theme.muted);
                        }
                        end = bx - isz - cw * 1.4;
                    }
                }
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
                let name = ctx.fit(&name, end - body.x - pad, font::UI | font::SMALL);
                ctx.text(L_TERM, body.x + pad, ty, &name, theme.muted, font::UI | font::SMALL);
            }
        }

        // Nothing to show: display the message in the row area.
        let empty = match (searching, self.rows.is_empty()) {
            (true, true) if self.files.is_none() => Some(t(S::SideFilesLoading)),
            (true, true) => Some(t(S::SideNoFileMatches)),
            (false, true) => Some(match self.dirs.get(&root) {
                Some(Err(_)) => t(S::SideFolderError),
                _ => t(S::SideEmptyFolder),
            }),
            _ => None,
        };
        if let Some(msg) = empty {
            let r = Rect::new(body.x, body.y + head_h, body.w, (body.h - head_h).max(ch * 3.0));
            smart::center_text(ctx, Rect::new(r.x, r.y, r.w, (r.h * 0.6).round()), msg, None);
            ctx.frame.set_clip(prev_clip);
            return;
        }

        let row_h = self.row_h;
        let indent = (ui.h * 0.95).round();
        let chev = (ui.h * 0.62).round();
        let isz = (ui.h * 0.95).round();
        let gap = (cw * 0.7).round();
        let base = body.x + inset + (cw * 0.45).round();
        let small_dy = (ui.baseline - small.baseline).round();
        let modified = theme.ansi[3];
        let first = ((self.scroll - head_h) / row_h).floor().max(0.0) as usize;
        let last = (((self.scroll - head_h + body.h) / row_h).ceil().max(0.0) as usize + 1).min(self.rows.len());
        for i in first..last {
            let row = &self.rows[i];
            let y = (body.y + head_h + i as f32 * row_h - self.scroll).round();
            let selected = self.selected.as_deref() == Some(row.path.as_path());
            let is_open = open == Some(row.path.as_path());
            let hovered = self.hover == Some(i) && self.drag.is_none();
            let glow = match (selected, focused) {
                (true, true) => Some((theme.accent, 0.13)),
                _ if selected || hovered || is_open => Some((theme.fg, if is_open && !hovered { 0.07 } else { 0.05 })),
                _ => None,
            };
            if let Some((c, a)) = glow {
                let r = Rect::new(body.x + inset, y, body.w - 2.0 * inset, row_h);
                ctx.rounded(L_TERM, r, (6.0 * s).round(), c.alpha(a));
            }
            let mid = y + row_h / 2.0;
            let x0 = base + if searching { 0.0 } else { row.depth as f32 * indent };
            let rel = self.rel(&row.path);
            let name = row.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let git = self.git.as_ref();
            let ignored = name == ".git" || git.is_some_and(|g| g.ignored(&rel));
            let mark = if row.kind == Kind::File { git.and_then(|g| g.mark(&rel)) } else { None };
            let dirty = row.kind == Kind::Dir && !ignored && git.is_some_and(|g| g.dirty(&rel));
            let mark_color = mark.map(|m| status_color(m, theme.success, modified, theme.accent));

            // Disclosure chevron (for folders) and icon. Search results omit chevrons, keeping
            // the icon and filename aligned in their columns (name aligned with the search field).
            let ix = x0 + chev + (cw * 0.25).round();
            if row.kind == Kind::Dir && !searching {
                let icon = if self.expanded.contains(&row.path) { Icon::ChevronDown } else { Icon::ChevronRight };
                if let Some(g) = ctx.renderer.icon(icon, chev as u32) {
                    ctx.frame.glyph(L_TERM, &g, x0.round(), (mid - chev / 2.0).round(), theme.muted);
                }
            }
            let iy = (mid - isz / 2.0).round();
            let dim = if ignored { 0.5 } else { 1.0 };
            if row.kind != Kind::Error {
                row.icon().draw(ctx, L_TERM, ix.round(), iy, isz, dim);
            }

            // Right side, git status: change letter for files or a dot for dirty folders.
            let mut text_end = right;
            if let (Some(m), Some(c)) = (mark, mark_color) {
                let letter = m.letter();
                let lw = ctx.text_width_in(letter, font::UI | font::SMALL);
                let lx = (right - lw).round();
                ctx.text(L_TERM, lx, (mid - ui.h / 2.0).round() + small_dy, letter, c, font::UI | font::SMALL);
                text_end = lx - cw;
            } else if dirty {
                let d = (ui.h * 0.3).round();
                let (dx, dy) = ((right - d).round(), (mid - d / 2.0).round());
                ctx.rounded(L_TERM, Rect::new(dx, dy, d, d), d / 2.0, modified.mix(theme.muted, 0.35));
                text_end = dx - cw;
            }

            let tx = (ix + isz + gap).round();
            let ty = (mid - ui.h / 2.0).round();
            if row.kind == Kind::Error {
                let msg = ctx.fit(t(S::SideFolderError), text_end - x0, font::UI | font::SMALL);
                ctx.text(L_TERM, x0.round(), ty + small_dy, &msg, theme.muted, font::UI | font::SMALL);
                continue;
            }
            let color = if let Some(c) = mark_color {
                c
            } else if ignored {
                theme.muted.alpha(0.75)
            } else {
                theme.fg
            };
            let shown = ctx.fit(&name, (text_end - tx).max(cw), font::UI);
            let after = ctx.text(L_TERM, tx, ty, &shown, color, font::UI);
            // When searching, show the parent directory dimmed after the filename.
            if searching {
                if let Some(dir) = rel.rsplit_once('/').map(|(d, _)| d) {
                    let dx = (after + cw * 0.8).round();
                    if text_end - dx > 3.0 * cw {
                        let dir = ctx.fit_tail(dir, text_end - dx, font::UI | font::SMALL);
                        ctx.text(L_TERM, dx, ty + small_dy, &dir, theme.muted, font::UI | font::SMALL);
                    }
                }
            }
        }
        ctx.frame.set_clip(prev_clip);
    }

    /// Dragged item pill drawn next to the cursor with its icon and name.
    pub(super) fn draw_drag(&self, ctx: &mut Ctx, bg: Color) {
        let Some((path, icon, x, y)) = &self.drag else { return };
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let ui = ctx.fonts.cell(font::UI);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = ctx.fit(&name, 30.0 * cw, font::UI);
        let isz = (ui.h * 0.95).round();
        let pad = (cw * 0.9).round();
        let h = (ui.h * 1.8).round();
        let w = (pad + isz + cw * 0.6 + ctx.text_width_in(&name, font::UI) + pad).round();
        let r = Rect::new((x + 10.0 * s).round(), (y + 6.0 * s).round(), w, h);
        let line = (s * 0.5).round().max(1.0);
        ctx.rounded(L_TOP, r, (7.0 * s).round(), bg.mix(theme.fg, 0.25));
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(L_TOP, inner, (7.0 * s).round() - line, bg.mix(theme.fg, 0.1));
        let mid = r.y + h / 2.0;
        let (ix, iy) = (r.x + pad, (mid - isz / 2.0).round());
        icon.draw(ctx, L_TOP, ix, iy, isz, 1.0);
        ctx.text(L_TOP, (ix + isz + cw * 0.6).round(), (mid - ui.h / 2.0).round(), &name, theme.fg, font::UI);
    }

    /// Adjusts scroll offset to keep the selected row visible and clamps to content bounds.
    fn settle_scroll(&mut self) {
        let max = (self.content_h - self.body.h).max(0.0);
        if std::mem::take(&mut self.reveal) {
            if let Some(i) = self.selected.as_deref().and_then(|p| self.index_of(p)) {
                let top = self.first_y + i as f32 * self.row_h;
                if top < self.scroll {
                    self.scroll = top;
                } else if top + self.row_h > self.scroll + self.body.h {
                    self.scroll = top + self.row_h - self.body.h;
                }
            }
        }
        self.scroll = self.scroll.clamp(0.0, max);
    }
}

/// Appends rows for entries in `dir` and recursively for each expanded subfolder.
fn push_children(
    rows: &mut Vec<Row>,
    dirs: &HashMap<PathBuf, Result<Vec<Entry>, String>>,
    expanded: &HashSet<PathBuf>,
    dir: &Path,
    depth: u16,
) {
    match dirs.get(dir) {
        Some(Ok(list)) => {
            for e in list {
                let path = dir.join(&e.name);
                let open = e.dir && expanded.contains(&path);
                rows.push(Row::new(path.clone(), depth, if e.dir { Kind::Dir } else { Kind::File }));
                if open {
                    push_children(rows, dirs, expanded, &path, depth + 1);
                }
            }
        },
        Some(Err(_)) if depth > 0 => rows.push(Row::new(dir.join(""), depth, Kind::Error)),
        _ => {},
    }
}

/// Color for each git status, matching the diff panel.
fn status_color(st: Status, add: Color, modified: Color, accent: Color) -> Color {
    match st {
        Status::Added | Status::Untracked => add,
        Status::Renamed => accent,
        Status::Modified | Status::Deleted => modified,
    }
}

/// Preserves the row's icon during drag even if the displayed name is truncated.
#[derive(Clone, Copy)]
struct EntryIcon {
    folder: bool,
    symbol: Option<Symbol>,
}

impl EntryIcon {
    fn draw(self, ctx: &mut Ctx, layer: usize, x: f32, y: f32, size: f32, alpha: f32) {
        let outline = match (self.folder, self.symbol) {
            (true, Some(_)) => Some(Icon::FolderBadge),
            (true, None) => Some(Icon::Folder),
            (false, None) => Some(Icon::File),
            (false, Some(_)) => None,
        };
        if let Some(g) = outline.and_then(|i| ctx.renderer.icon(i, size as u32)) {
            ctx.frame.glyph(layer, &g, x, y, ctx.theme.muted.alpha(alpha));
        }
        let Some(symbol) = self.symbol else { return };
        let sz = (size * if self.folder { 0.58 } else { 0.82 }).round();
        let off = if self.folder { size - sz + (size * 0.05).round() } else { ((size - sz) / 2.0).round() };
        let (ink, own) = ctx.renderer.file_logo(symbol, ctx.theme.dark, sz as u32);
        for g in [ink, own].into_iter().flatten() {
            ctx.frame.glyph(layer, &g, x + off, y + off, ctx.theme.fg.alpha(alpha));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_at(root: &Path) -> Tree {
        let mut t = Tree::default();
        t.sync(Some(root), false, Instant::now());
        t
    }

    #[test]
    fn search_and_drag_keep_the_same_icon_for_long_names() {
        let root = PathBuf::from("/project");
        let name = "src/a-very-long-name-that-does-not-fit-in-the-drag-label.test.tsx";
        let mut t =
            Tree { root: Some(root.clone()), files: Some((vec![name.into()], Instant::now())), ..Tree::default() };
        t.build("tsx");
        let symbol = fileicons::of(&root.join(name), false);
        assert!(symbol.is_some());
        assert_eq!(t.rows[0].icon().symbol, symbol);
        t.body = Rect::new(0.0, 0.0, 200.0, 100.0);
        t.row_h = 24.0;
        t.press(12.0, 12.0, false);
        assert!(t.drag_move(80.0, 12.0, 1.0));
        assert_eq!(t.drag.as_ref().unwrap().1.symbol, symbol);
    }

    #[test]
    fn expanding_shows_children_and_left_goes_up() {
        let tmp = std::env::temp_dir().join(format!("midterm-tree-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src/inner")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "").unwrap();
        std::fs::write(tmp.join("README.md"), "").unwrap();
        let mut t = tree_at(&tmp);
        t.build("");
        let names = |t: &Tree| -> Vec<String> { t.rows.iter().map(|r| t.rel(&r.path)).collect() };
        assert_eq!(names(&t), ["src", "README.md"]);
        assert!(matches!(t.toggle(&tmp.join("src")), Act::Sync));
        t.build("");
        assert_eq!(names(&t), ["src", "src/inner", "src/main.rs", "README.md"]);
        assert_eq!(t.rows[2].depth, 1);
        // Expansion state is remembered when returning to the project.
        t.sync(Some(&std::env::temp_dir()), false, Instant::now());
        t.sync(Some(&tmp), false, Instant::now());
        t.build("");
        assert_eq!(names(&t).len(), 4);
        t.fold_all();
        t.build("");
        assert_eq!(names(&t), ["src", "README.md"]);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_pending_refresh_is_repeated_once_it_returns() {
        let tmp = std::env::temp_dir();
        let now = Instant::now();
        let mut t = Tree::default();
        let Some(Job::Refresh { gen, .. }) = t.sync(Some(&tmp), false, now) else { panic!("sin trabajo") };
        assert!(t.sync(None, true, now).is_none());
        let snap = filetree::Snapshot {
            gen,
            root: filetree::project_root(&tmp),
            dirs: vec![],
            git: None,
            took: Duration::ZERO,
        };
        let (_, again) = t.loaded(Loaded::Refresh(Box::new(snap)), now);
        assert!(matches!(again, Some(Job::Refresh { .. })));
    }
}
