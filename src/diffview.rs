//! Diff panel: the `git diff` of the active pane's repository, docked to the right of the window
//! or full-screen. Dragging its edge to the right folds it into a vertical tab, just like terminal
//! panes; clicking it opens it back up.
//!
//! Drawn with the same renderer as the terminal and only for visible rows: opening and scrolling
//! costs the same with 10 changed lines as with 100,000. Rows are stored flattened (header, line,
//! collapsed context…) with their position in line heights, so finding the first visible row is a
//! binary search and zooming does not shift anything out of place.

mod code;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthChar;
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use crate::config::{Color, Theme};
use crate::diff::{DiffSet, FileDiff, Kind, Status};
use crate::diffedit::{self, Edit, Motion, Pos, SaveError, SaveMode, StartError};
use crate::draw::{truncate, Ctx, SearchButton, SEARCH_CAP};
use crate::font;
use crate::gitrun::Op;
use crate::i18n::{self, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_DECOR, L_PANE_UI, L_TERM, L_UI};
use crate::search::Needle;
use crate::syntax::{self, Lang, Tok};

/// Heights, in lines.
const TOP: f32 = 0.75;
const HEADER: f32 = 2.0;
const NOTE: f32 = 2.2;
const FOOT: f32 = 0.45;
const SPACE: f32 = 0.9;
const END: f32 = 4.0;
/// Number of lines to keep above when jumping to a change.
const LEAD: f32 = 4.0;
const TAB: usize = diffedit::TAB;
/// Maximum interval between two clicks to count as double or triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// Minimum widths, in columns: for the open panel and for what remains for the terminal.
const MIN_PANEL: f32 = 60.0;
const MIN_TERM: f32 = 36.0;
/// The file viewer allows editing up to this size (each keystroke re-indexes the entire text);
/// larger files remain read-only.
const EDIT_LIMIT: usize = 4 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    Header(u32),
    /// File and line in the diff.
    Line(u32, u32),
    /// Side-by-side diff pair: file, optional left (old) line index, optional right (new) line index.
    Pair(u32, Option<u32>, Option<u32>),
    /// Hidden context: new lines `from..to`, before `hunk`.
    Gap {
        file: u32,
        from: u32,
        to: u32,
        hunk: u32,
    },
    /// Expanded context line (line number on disk).
    Src(u32, u32),
    Note(u32),
    Foot(u32),
    Space,
}

impl Row {
    fn height(self) -> f32 {
        match self {
            Row::Header(_) => HEADER,
            Row::Note(_) => NOTE,
            Row::Foot(_) => FOOT,
            Row::Space => SPACE,
            _ => 1.0,
        }
    }

    fn file(self) -> Option<u32> {
        match self {
            Row::Header(f) | Row::Line(f, _) | Row::Pair(f, _, _) | Row::Src(f, _) | Row::Note(f) | Row::Foot(f) => {
                Some(f)
            },
            Row::Gap { file, .. } => Some(file),
            Row::Space => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Close,
    Maximize,
    Header(u32),
    Gap(u32, u32),
    /// A line on the new side that can be edited: file and line number.
    Code(u32, u32),
    Side(u32),
    Thumb,
    Track,
    Divider,
    /// The vertical tab of the folded panel.
    Fold,
    /// The file viewer search box: a button or (`None`) the card itself.
    Find(Option<SearchButton>),
    Suggestion(usize),
    Suggest,
    Save,
    Search,
    Undo,
    Redo,
    Problems,
    SplitToggle,
    CommitBtn,
    PushBtn,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    /// `from`: the fraction when dragging started, restored when folding and unfolding.
    Divider {
        from: f32,
    },
    Thumb {
        grab: f32,
    },
    /// Selecting text in the file being edited.
    Select,
}

/// What the App needs to do after a panel event.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    /// Size or mode (docked / full-screen) has changed.
    Relayout,
    Copy(String),
    /// Copy silently (the selection while editing).
    Clipboard(String),
    Reload,
    /// A notification (failed to save…).
    Toast(String),
    /// The diff does not match what is on disk: notify and reload.
    Stale(String),
    /// Send accumulated review comments to the agent (`prompt`, count).
    SendReview(String, usize),
    /// Stage (`stage: true`) or discard (`stage: false`) an individual hunk.
    ApplyHunk {
        file: usize,
        hunk: usize,
        stage: bool,
    },
    /// Git command for the whole repository. A commit still lacks its message.
    Git(Op),
    /// Return focus to the terminal.
    Unfocus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewComment {
    pub path: String,
    pub line: u32,
    pub hunk_ctx: String,
    pub snippet: String,
    pub body: String,
}

struct CommentDraft {
    path: String,
    line: u32,
    hunk_ctx: String,
    snippet: String,
    text: String,
    cursor: usize,
}

/// The targeted line (by pointer or viewport) and the hunk it falls in, if any.
struct Target {
    file: usize,
    hunk: Option<usize>,
    line: u32,
    snippet: String,
}

/// The source viewer shares navigation, docking, and code rendering with the diff view.
pub struct FilePage {
    pub pane: usize,
    pub path: PathBuf,
    pub lang: &'static Lang,
    icon: Option<crate::fileicons::Symbol>,
    focus: Option<usize>,
    content: Option<Result<crate::source::Source, String>>,
    /// The file on disk to save to, if editable (see `source::edit_target`).
    target: Option<PathBuf>,
    mask: Option<PageMask>,
}

struct PageMask {
    first: u32,
    rows: Vec<Vec<Range<usize>>>,
}

impl FilePage {
    fn name(&self) -> &str {
        self.path.file_name().and_then(|s| s.to_str()).unwrap_or("")
    }
}

/// The file viewer search box (⌘F).
struct Find {
    query: String,
    opts: crate::search::SearchOptions,
    /// Matches from top to bottom (0-based line and byte range), at most `SEARCH_CAP`.
    hits: Vec<(usize, Range<usize>)>,
    /// The current match index in `hits`.
    current: Option<usize>,
    /// Keystrokes go to the search box (clicking in the code returns them to the file).
    focused: bool,
}

pub struct DiffView {
    pub file: Option<FilePage>,
    pub set: Option<DiffSet>,
    pub loading: bool,
    pub gen: u64,
    /// Another reload request arrived while loading.
    pub pending: bool,
    /// The hunk currently being staged or discarded on another thread: do not start another.
    pub applying: Option<u64>,
    /// Directory of the last load (to follow the active terminal pane).
    pub cwd: Option<PathBuf>,
    pub focused: bool,
    pub maximized: bool,
    /// Side-by-side diff mode (toggled with `v` or header pill).
    pub side_by_side: bool,
    /// Folded into a vertical tab on the right (never at the same time as `maximized`).
    pub folded: bool,
    /// Fraction of the width occupied when docked.
    frac: f32,
    /// Width of the folded tab (set by `layout`).
    fold_w: f32,
    /// Panel area and full content area (set by `layout`).
    pub rect: Rect,
    content: Rect,
    /// Covers the entire content area (maximized or narrow window).
    pub covers: bool,
    collapsed: HashMap<String, bool>,
    /// Expanded context: `[from, to)` ranges of new lines. A gap is expanded if it overlaps
    /// any range (when editing, ranges shift along with the lines).
    expanded: HashMap<String, Vec<(u32, u32)>>,
    /// The file currently being edited manually. In the file viewer, whenever editable.
    edit: Option<Edit>,
    find: Option<Find>,
    code: code::Code,
    /// Last click (when, where, and consecutive count), for double and triple clicks.
    clicks: Option<(Instant, f32, f32, u8)>,
    rows: Vec<Row>,
    ys: Vec<f32>,
    total: f32,
    /// Row range `[header, end)` for each file.
    files: Vec<(usize, usize)>,
    /// Rows where a change block begins.
    changes: Vec<usize>,
    scroll: f32,
    hscroll: f32,
    side_scroll: f32,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Pointer position, if hovering: when scrolling, a different row moves under it.
    pointer: Option<(f32, f32)>,
    /// Last navigation was via keyboard: the top row takes precedence over the pointer row.
    keyed: bool,
    /// File and hunk that will be discarded if `X` is pressed again.
    armed: Option<(usize, usize)>,
    drag: Option<Drag>,
    body: Rect,
    side: Option<Rect>,
    cell: (f32, f32),
    scale: f32,
    scratch: Vec<(u32, Tok)>,
    /// Accumulated review comments to send to the agent with ⌘↩.
    comments: Vec<ReviewComment>,
    /// Composer opened by pressing `c` on a line or hunk.
    comment_draft: Option<CommentDraft>,
}

impl DiffView {
    pub fn new() -> DiffView {
        DiffView {
            file: None,
            set: None,
            loading: false,
            gen: 0,
            pending: false,
            applying: None,
            cwd: None,
            focused: true,
            maximized: false,
            side_by_side: false,
            folded: false,
            frac: 0.5,
            fold_w: 0.0,
            rect: Rect::default(),
            content: Rect::default(),
            covers: false,
            collapsed: HashMap::new(),
            expanded: HashMap::new(),
            edit: None,
            find: None,
            code: code::Code::default(),
            clicks: None,
            rows: Vec::new(),
            ys: Vec::new(),
            total: 0.0,
            files: Vec::new(),
            changes: Vec::new(),
            scroll: 0.0,
            hscroll: 0.0,
            side_scroll: 0.0,
            hits: Vec::new(),
            hover: None,
            pointer: None,
            keyed: true,
            armed: None,
            drag: None,
            body: Rect::default(),
            side: None,
            cell: (8.0, 16.0),
            scale: 1.0,
            scratch: Vec::new(),
            comments: Vec::new(),
            comment_draft: None,
        }
    }

    pub fn for_source(pane: usize, path: PathBuf, focus: Option<usize>) -> Self {
        let lang = syntax::detect(&path.to_string_lossy());
        let icon = crate::fileicons::of(&path, false);
        let file = FilePage { pane, path, lang, icon, focus, content: None, target: None, mask: None };
        Self { file: Some(file), ..Self::new() }
    }

    /// Loaded file content (on open or reload). Edited directly: unsaved edits (or content
    /// matching disk) are kept as-is; otherwise, editing continues on the new content.
    pub fn source_loaded(&mut self, result: Result<crate::source::Source, String>) {
        let Some(file) = self.file.as_mut() else { return };
        let lines = result.as_ref().map_or(0, |src| src.lines() as usize);
        self.total = lines as f32;
        file.focus = file.focus.filter(|n| (1..=lines).contains(n));
        let first = file.content.is_none();
        if first {
            self.scroll = file.focus.unwrap_or(1).saturating_sub(4) as f32;
        }
        self.loading = false;
        file.mask = None;
        let dirty = self.edit.as_ref().is_some_and(Edit::dirty);
        if !dirty {
            file.target = crate::source::edit_target(&file.path);
        }
        match &result {
            // If reading failed, unsaved edits are not lost either.
            _ if dirty => {},
            Ok(src) if file.target.is_some() && src.text().len() <= EDIT_LIMIT => match self.edit.as_ref() {
                Some(e) if e.base() == src.text() => {},
                old => {
                    let mut e = Edit::plain(file.path.to_string_lossy().into_owned(), src);
                    e.cur = match (old, file.focus) {
                        (Some(old), _) => e.clamp(old.cur),
                        (None, Some(n)) => {
                            let line = e.line(n - 1);
                            Pos::new(n - 1, line.len() - line.trim_start().len())
                        },
                        (None, None) => Pos::default(),
                    };
                    self.edit = Some(e);
                },
            },
            _ => self.edit = None,
        }
        // An empty file has one editable line. Saving the first trailing newline also leaves
        // an empty line in the editor that the disk reader does not count.
        file.content = Some(if let Some(e) = self.edit.as_ref().filter(|e| dirty || e.lines() != lines) {
            self.total = e.lines() as f32;
            Ok(e.source(file.lang))
        } else {
            result
        });
        self.code = code::Code::default();
        self.find_refresh();
    }

    /// True if this is a file viewer (not the diff panel).
    pub fn is_page(&self) -> bool {
        self.file.is_some()
    }

    pub fn root(&self) -> Option<PathBuf> {
        self.set.as_ref().filter(|s| s.error.is_none()).map(|s| s.root.clone())
    }

    /// Splits `content` between the panel and terminal panes: (panel, terminal, covers).
    /// If the panel covers everything, the terminal keeps its size (no resize on maximize).
    /// When folded, it takes `fold_w` on the right.
    pub fn split(&self, content: Rect, cell_w: f32, fold_w: f32) -> (Rect, Rect, bool) {
        if self.folded {
            let w = fold_w.min(content.w);
            let panel = Rect::new(content.x + content.w - w, content.y, w, content.h);
            return (panel, Rect::new(content.x, content.y, content.w - w, content.h), false);
        }
        let min_panel = MIN_PANEL * cell_w;
        let min_term = MIN_TERM * cell_w;
        // Avoid `clamp`: in a narrow window the minimum exceeds the maximum (and `clamp` would panic).
        let w = (content.w * self.frac).round().max(min_panel).min(content.w - min_term);
        if self.maximized || w < min_panel || content.w - w < min_term {
            return (content, content, true);
        }
        let panel = Rect::new(content.x + content.w - w, content.y, w, content.h);
        (panel, Rect::new(content.x, content.y, panel.x - content.x, content.h), false)
    }

    /// Positions the panel and returns the remaining area for the terminal.
    pub fn layout(&mut self, content: Rect, cell_w: f32, fold_w: f32) -> Rect {
        let (panel, term, covers) = self.split(content, cell_w, fold_w);
        self.content = content;
        self.fold_w = fold_w;
        self.cell.0 = cell_w;
        self.rect = panel;
        self.covers = covers;
        self.clamp();
        term
    }

    /// Unfolds the panel (if folded) and focuses it.
    pub fn unfold(&mut self) -> Intent {
        self.focused = true;
        if std::mem::take(&mut self.folded) {
            self.hover = None;
            Intent::Relayout
        } else {
            Intent::Redraw
        }
    }

    /// When dragging the divider, the panel targets width `want`: below the minimum it folds;
    /// while folded, it opens once past it. Snaps at the midpoint between the two widths, like
    /// terminal panes, to avoid jitter. `from`: the fraction restored when folding.
    fn drag_to(&mut self, want: f32, from: f32) -> Intent {
        let c = self.content;
        if c.w <= 0.0 {
            return Intent::None;
        }
        let mid = (MIN_PANEL * self.cell.0 + self.fold_w) / 2.0;
        let unfolded = self.folded;
        if self.folded {
            if want <= mid {
                return Intent::None;
            }
            self.folded = false;
            self.focused = true;
        } else if want < mid {
            self.folded = true;
            self.focused = false;
            self.hover = None;
            self.frac = from;
            return Intent::Relayout;
        }
        let frac = (want / c.w).clamp(0.2, 0.85);
        if unfolded || (frac - self.frac).abs() > f32::EPSILON {
            self.frac = frac;
            return Intent::Relayout;
        }
        Intent::None
    }

    /// ⌘↑ / ⌘↓ while the panel is focused.
    pub fn edge(&mut self, end: bool) -> Intent {
        self.keyed = true;
        self.scroll_to(if end { f32::MAX } else { 0.0 })
    }

    /// Whether the point falls inside the panel (or on its resize divider).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.rect.contains(x, y) || self.divider_hit(x, y)
    }

    fn divider_hit(&self, x: f32, y: f32) -> bool {
        let tol = (4.0 * self.scale).round();
        !self.covers && y >= self.rect.y && y < self.rect.y + self.rect.h && (x - self.rect.x).abs() <= tol
    }

    // ───────────────────────── Data ─────────────────────────

    /// New git data. If it is the same repository, preserves collapsed state, scroll position, and
    /// the file being edited: unsaved edits (or content matching disk) stay as-is; if modified
    /// externally on disk with no pending changes, editing continues on the new content. Returns a
    /// warning if unsaved edits could not be saved.
    pub fn set_data(&mut self, mut set: DiffSet) -> Option<String> {
        let same = self.set.as_ref().is_some_and(|s| s.root == set.root) && set.error.is_none();
        if !same {
            if let Err(message) = self.stop_edit() {
                // Keep the original editor and root until the conflict is resolved.
                return Some(message);
            }
        } else if let Some(e) = self.edit.as_mut() {
            let incoming = set.files.iter().position(|f| f.path == e.path);
            let disk = incoming.and_then(|i| set.files[i].source.as_ref()).map(|s| s.text());
            if e.dirty() || disk == Some(e.base()) {
                let ours = self.set.as_mut().and_then(|s| {
                    let i = s.files.iter().position(|f| f.path == e.path)?;
                    Some(s.files.remove(i))
                });
                if let Some(ours) = ours {
                    match incoming {
                        Some(i) => set.files[i] = ours,
                        None => {
                            let at = set.files.partition_point(|f| f.path < ours.path);
                            set.files.insert(at, ours);
                        },
                    }
                    set.added = set.files.iter().map(|f| f.added).sum();
                    set.removed = set.files.iter().map(|f| f.removed).sum();
                }
            } else {
                let (cur, anchor) = (e.cur, e.anchor);
                self.edit = incoming.and_then(|i| Edit::start(&set.files[i], &set.root).ok()).map(|mut e| {
                    e.cur = e.clamp(cur);
                    e.anchor = anchor.map(|p| e.clamp(p));
                    e
                });
            }
        }
        let anchor = if same { self.anchor() } else { None };
        if !same {
            self.collapsed.clear();
            self.expanded.clear();
            self.scroll = 0.0;
            self.hscroll = 0.0;
            self.side_scroll = 0.0;
        } else {
            self.collapsed.retain(|p, _| set.files.iter().any(|f| f.path == *p));
            self.expanded.retain(|p, _| set.files.iter().any(|f| f.path == *p));
        }
        self.set = Some(set);
        // Hit regions belong to the previous frame: invalid until the next draw.
        self.hits.clear();
        self.hover = None;
        self.armed = None;
        self.rebuild();
        if let Some((path, off)) = anchor {
            if let Some(fi) = self.file_index(&path) {
                self.scroll = self.ys[self.files[fi].0] + off;
            }
        }
        self.clamp();
        None
    }

    fn file_index(&self, path: &str) -> Option<usize> {
        self.set.as_ref()?.files.iter().position(|f| f.path == path)
    }

    /// Topmost file and scroll offset within it.
    fn anchor(&self) -> Option<(String, f32)> {
        let fi = self.current_file()?;
        let f = self.set.as_ref()?.files.get(fi)?;
        Some((f.path.clone(), self.scroll - self.ys[self.files[fi].0]))
    }

    fn collapsed(&self, f: &FileDiff) -> bool {
        self.collapsed.get(&f.path).copied().unwrap_or(f.heavy)
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        let mut files = Vec::new();
        let mut changes = Vec::new();
        if let Some(set) = &self.set {
            for (i, f) in set.files.iter().enumerate() {
                let fi = i as u32;
                let header = rows.len();
                rows.push(Row::Header(fi));
                // While editing, an unchanged file shows its (collapsed) content to continue editing.
                let editing = self.edit.as_ref().is_some_and(|e| e.path == f.path);
                let src_lines = f.source.as_ref().map_or(0, |s| s.lines());
                if !self.collapsed(f) {
                    if editing && src_lines == 0 {
                        rows.push(Row::Src(fi, 1));
                    } else if f.lines.is_empty() && !editing {
                        rows.push(Row::Note(fi));
                    } else {
                        let open = self.expanded.get(&f.path);
                        let gap = |rows: &mut Vec<Row>, from: u32, to: u32, hunk: u32| {
                            if f.source.is_some() && open.is_some_and(|v| v.iter().any(|&(a, b)| a < to && from < b)) {
                                rows.extend((from..to).map(|n| Row::Src(fi, n)));
                            } else {
                                rows.push(Row::Gap { file: fi, from, to, hunk });
                            }
                        };
                        let mut prev_end = 1;
                        for (hi, h) in f.hunks.iter().enumerate() {
                            if h.new_first() > prev_end {
                                gap(&mut rows, prev_end, h.new_first(), hi as u32);
                            }
                            if self.side_by_side {
                                let mut li = h.first;
                                while li < h.end {
                                    if f.lines[li].kind == Kind::Ctx {
                                        rows.push(Row::Pair(fi, Some(li as u32), Some(li as u32)));
                                        li += 1;
                                    } else {
                                        changes.push(rows.len());
                                        let mut dels = Vec::new();
                                        let mut adds = Vec::new();
                                        while li < h.end && f.lines[li].kind != Kind::Ctx {
                                            if f.lines[li].kind == Kind::Del {
                                                dels.push(li as u32);
                                            } else {
                                                adds.push(li as u32);
                                            }
                                            li += 1;
                                        }
                                        let n = dels.len().max(adds.len());
                                        for k in 0..n {
                                            rows.push(Row::Pair(fi, dels.get(k).copied(), adds.get(k).copied()));
                                        }
                                    }
                                }
                            } else {
                                for li in h.first..h.end {
                                    let kind = f.lines[li].kind;
                                    if kind != Kind::Ctx && (li == h.first || f.lines[li - 1].kind == Kind::Ctx) {
                                        changes.push(rows.len());
                                    }
                                    rows.push(Row::Line(fi, li as u32));
                                }
                            }
                            prev_end = prev_end.max(h.new_end());
                        }
                        if let Some(src) = &f.source {
                            if prev_end <= src.lines() {
                                gap(&mut rows, prev_end, src.lines() + 1, f.hunks.len() as u32);
                            }
                        }
                    }
                    rows.push(Row::Foot(fi));
                }
                files.push((header, rows.len()));
                rows.push(Row::Space);
            }
        }
        let mut ys = Vec::with_capacity(rows.len());
        let mut y = TOP;
        for r in &rows {
            ys.push(y);
            y += r.height();
        }
        self.total = y + END - if rows.is_empty() { 0.0 } else { SPACE };
        self.rows = rows;
        self.ys = ys;
        self.files = files;
        self.changes = changes;
    }

    // ───────────────────────── Scrolling ─────────────────────────

    fn view_rows(&self) -> f32 {
        if self.body.h > 0.0 {
            self.body.h / self.cell.1
        } else {
            (self.rect.h / self.cell.1 - 4.0).max(1.0)
        }
    }

    fn max_scroll(&self) -> f32 {
        (self.total - self.view_rows()).max(0.0)
    }

    fn clamp(&mut self) {
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
        self.hscroll = self.hscroll.max(0.0);
    }

    fn scroll_by(&mut self, rows: f32) -> Intent {
        let old = self.scroll;
        self.scroll += rows;
        self.clamp();
        if self.scroll != old {
            Intent::Redraw
        } else {
            Intent::None
        }
    }

    fn scroll_to(&mut self, y: f32) -> Intent {
        let old = self.scroll;
        self.scroll = y;
        self.clamp();
        if self.scroll != old {
            Intent::Redraw
        } else {
            Intent::None
        }
    }

    /// First visible row (starting from `y` in lines).
    fn row_at(&self, y: f32) -> usize {
        self.ys.partition_point(|&r| r <= y).saturating_sub(1)
    }

    /// File currently being read: the one at the row just below the sticky header.
    fn current_file(&self) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let i = self.row_at(self.scroll + HEADER * 0.5);
        match self.rows[i].file() {
            Some(f) => Some(f as usize),
            None => self.rows[i + 1..].iter().find_map(|r| r.file()).map(|f| f as usize),
        }
    }

    pub fn current_path(&self) -> Option<String> {
        if let Some(file) = &self.file {
            return Some(file.path.to_string_lossy().into_owned());
        }
        let fi = self.current_file()?;
        Some(self.set.as_ref()?.files.get(fi)?.path.clone())
    }

    fn jump_file(&mut self, delta: i32) -> Intent {
        let headers: Vec<f32> = self.files.iter().map(|&(h, _)| self.ys[h] - TOP * 0.5).collect();
        let target = if delta > 0 {
            headers.iter().copied().find(|&y| y > self.scroll + 0.01)
        } else {
            headers.iter().rev().copied().find(|&y| y < self.scroll - 0.01)
        };
        match target {
            Some(y) => self.scroll_to(y),
            None if delta > 0 => self.scroll_to(f32::MAX),
            None => self.scroll_to(0.0),
        }
    }

    fn jump_change(&mut self, delta: i32) -> Intent {
        let ys: Vec<f32> = self.changes.iter().map(|&r| self.ys[r] - LEAD).collect();
        let target = if delta > 0 {
            ys.iter().copied().find(|&y| y > self.scroll + 0.01)
        } else {
            ys.iter().rev().copied().find(|&y| y < self.scroll - 0.01)
        };
        match target {
            Some(y) => self.scroll_to(y),
            None => Intent::None,
        }
    }

    // ───────────────────────── Fold and unfold ─────────────────────────

    fn toggle_file(&mut self, fi: usize) -> Intent {
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(fi)) else { return Intent::None };
        let path = f.path.clone();
        let now = !self.collapsed(f);
        let h = self.files[fi].0;
        // Keep the header in place on screen (or at the top if it was sticky).
        let rel = (self.ys[h] - self.scroll).max(0.0);
        self.collapsed.insert(path, now);
        self.rebuild();
        self.scroll = self.ys[self.files[fi].0] - rel;
        self.clamp();
        Intent::Redraw
    }

    fn toggle_all(&mut self) -> Intent {
        let Some(set) = &self.set else { return Intent::None };
        let any_open = set.files.iter().any(|f| !self.collapsed(f));
        let paths: Vec<String> = set.files.iter().map(|f| f.path.clone()).collect();
        let anchor = self.current_file();
        for p in paths {
            self.collapsed.insert(p, any_open);
        }
        self.rebuild();
        if let Some(fi) = anchor {
            self.scroll = self.ys[self.files[fi].0] - TOP * 0.5;
        }
        self.clamp();
        Intent::Redraw
    }

    fn expand_gap(&mut self, fi: u32, from: u32) -> Intent {
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(fi as usize)) else { return Intent::None };
        if f.source.is_none() {
            return Intent::None;
        }
        let to = self.rows.iter().find_map(|r| match *r {
            Row::Gap { file, from: a, to, .. } if file == fi && a == from => Some(to),
            _ => None,
        });
        let Some(to) = to else { return Intent::None };
        self.expanded.entry(f.path.clone()).or_default().push((from, to));
        self.rebuild();
        self.clamp();
        Intent::Redraw
    }

    /// Expands (or collapses back) all hidden context in the current file.
    fn toggle_context(&mut self) -> Intent {
        let Some(fi) = self.current_file() else { return Intent::None };
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(fi)) else { return Intent::None };
        if f.source.is_none() {
            return Intent::None;
        }
        let (h, e) = self.files[fi];
        let gaps: Vec<(u32, u32)> = self.rows[h..e]
            .iter()
            .filter_map(|r| match r {
                Row::Gap { from, to, .. } => Some((*from, *to)),
                _ => None,
            })
            .collect();
        let path = f.path.clone();
        let rel = self.scroll - self.ys[h];
        if gaps.is_empty() {
            self.expanded.remove(&path);
        } else {
            self.expanded.entry(path).or_default().extend(gaps);
        }
        self.rebuild();
        self.scroll = self.ys[self.files[fi].0] + rel.max(0.0);
        self.clamp();
        Intent::Redraw
    }

    // ───────────────────────── Keyboard ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        if self.comment_draft.is_some() {
            return self.comment_key(ev, mods);
        }
        if self.finding() {
            return self.find_key(ev, mods);
        }
        if self.edit.is_some() {
            return self.edit_key(ev, mods);
        }
        // An uppercase letter arrives after its ⇧: the modifier alone is not a keypress.
        if matches!(
            ev.logical_key,
            Key::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super | NamedKey::CapsLock)
        ) {
            return Intent::None;
        }
        if ev.text.as_deref() == Some("X") && !mods.control_key() {
            // Holding it down does not count as confirmation.
            return if ev.repeat { Intent::None } else { self.hunk_action(false) };
        }
        let armed = self.armed.take().is_some();
        if armed && ev.logical_key == Key::Named(NamedKey::Escape) {
            return Intent::Redraw;
        }
        let scroll = self.scroll;
        let i = self.browse_key(ev, mods);
        self.keyed |= self.scroll != scroll;
        if armed && i == Intent::None {
            Intent::Redraw
        } else {
            i
        }
    }

    fn browse_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let page = (self.view_rows() - 3.0).max(1.0);
        let ctrl = mods.control_key();
        let shift = mods.shift_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => return Intent::Close,
            Key::Named(NamedKey::ArrowDown) => return self.scroll_by(1.0),
            Key::Named(NamedKey::ArrowUp) => return self.scroll_by(-1.0),
            Key::Named(NamedKey::ArrowLeft) => return self.hscroll_by(-(TAB as f32)),
            Key::Named(NamedKey::ArrowRight) => return self.hscroll_by(TAB as f32),
            Key::Named(NamedKey::PageDown) => return self.scroll_by(page),
            Key::Named(NamedKey::PageUp) => return self.scroll_by(-page),
            Key::Named(NamedKey::Home) => return self.scroll_to(0.0),
            Key::Named(NamedKey::End) => return self.scroll_to(f32::MAX),
            Key::Named(NamedKey::Space) => return self.scroll_by(if shift { -page } else { page }),
            Key::Named(NamedKey::Tab) => return self.jump_file(if shift { -1 } else { 1 }),
            Key::Named(NamedKey::Enter) => {
                return match self.current_file() {
                    Some(fi) => self.toggle_file(fi),
                    None => Intent::None,
                }
            },
            _ => {},
        }
        let text = ev.text.as_deref().unwrap_or("");
        if ctrl {
            use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
            return match ev.key_without_modifiers().as_ref() {
                Key::Character("d") => self.scroll_by((page / 2.0).ceil()),
                Key::Character("u") => self.scroll_by(-(page / 2.0).ceil()),
                Key::Character("n") | Key::Character("e") => self.scroll_by(1.0),
                Key::Character("p") | Key::Character("y") => self.scroll_by(-1.0),
                _ => Intent::None,
            };
        }
        match text {
            "j" => self.scroll_by(1.0),
            "k" => self.scroll_by(-1.0),
            "h" => self.hscroll_by(-(TAB as f32)),
            "l" => self.hscroll_by(TAB as f32),
            "d" => self.scroll_by((page / 2.0).ceil()),
            "u" => self.scroll_by(-(page / 2.0).ceil()),
            "g" => self.scroll_to(0.0),
            "G" => self.scroll_to(f32::MAX),
            "n" => self.jump_change(1),
            "p" | "N" => self.jump_change(-1),
            "]" | "}" => self.jump_file(1),
            "[" | "{" => self.jump_file(-1),
            "o" | "x" => match self.current_file() {
                Some(fi) => self.toggle_file(fi),
                None => Intent::None,
            },
            "a" => self.toggle_all(),
            "e" => self.toggle_context(),
            "i" => self.edit_here(),
            "c" => self.start_comment(),
            "v" if self.file.is_none() => {
                self.side_by_side = !self.side_by_side;
                self.rebuild();
                Intent::Redraw
            },
            "C" if self.file.is_none() => Intent::Git(Op::Commit(String::new())),
            "S" if self.file.is_none() => Intent::Git(Op::StageAll),
            "U" if self.file.is_none() => {
                self.current_path().map_or(Intent::None, |path| Intent::Git(Op::Unstage(path)))
            },
            "P" if self.file.is_none() => Intent::Git(Op::Push),
            "Z" if self.file.is_none() => Intent::Git(Op::Stash),
            "s" => self.hunk_action(true),
            "r" => Intent::Reload,
            "y" => self.current_path().map(Intent::Copy).unwrap_or(Intent::None),
            "f" | "m" => {
                self.maximized = !self.covers;
                Intent::Relayout
            },
            "q" => Intent::Close,
            _ => Intent::None,
        }
    }

    fn hscroll_by(&mut self, cols: f32) -> Intent {
        let old = self.hscroll;
        self.hscroll = (self.hscroll + cols).max(0.0);
        if old != self.hscroll {
            Intent::Redraw
        } else {
            Intent::None
        }
    }

    pub fn toggle_maximized(&mut self) -> Intent {
        self.maximized = !self.covers;
        Intent::Relayout
    }

    // ───────────────────────── Editing ─────────────────────────

    /// Whether a file is currently being edited manually.
    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }

    pub fn commenting(&self) -> bool {
        self.comment_draft.is_some()
    }

    pub fn comment_text(&mut self, text: &str) -> Intent {
        let Some(d) = self.comment_draft.as_mut() else { return Intent::None };
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return Intent::None;
        }
        d.text.insert_str(d.cursor, &clean);
        d.cursor += clean.len();
        Intent::Redraw
    }

    /// The visible row at this point. The sticky header covers rows passing underneath it.
    fn row_under(&self, x: f32, y: f32) -> Option<Row> {
        let (card_x, card_w) = self.card();
        if self.is_page() || !self.body.contains(x, y) || x < card_x || x >= card_x + card_w {
            return None;
        }
        let at = self.scroll + (y - self.body.y) / self.cell.1;
        if let Some(fi) = self.rows.get(self.row_at(self.scroll)).and_then(|r| r.file()) {
            let (h, e) = self.files[fi as usize];
            let end = self.ys[e - 1] + self.rows[e - 1].height();
            if self.ys[h] < self.scroll && at < (self.scroll + HEADER).min(end) {
                return Some(Row::Header(fi));
            }
        }
        let i = self.row_at(at);
        let row = *self.rows.get(i)?;
        (at >= self.ys[i] && at < self.ys[i] + row.height()).then_some(row)
    }

    /// What drawing would register as a hit at this point (without waiting for a redraw).
    fn row_hit(&self, x: f32, y: f32) -> Option<Hit> {
        if self.is_page() {
            let n = (self.scroll + (y - self.body.y) / self.cell.1).floor().max(0.0) + 1.0;
            let code = self.edit.is_some() && self.body.contains(x, y) && n <= self.total;
            return code.then_some(Hit::Code(0, n as u32));
        }
        let files = &self.set.as_ref()?.files;
        match self.row_under(x, y)? {
            Row::Header(fi) => Some(Hit::Header(fi)),
            Row::Gap { file, from, .. } => Some(Hit::Gap(file, from)),
            Row::Line(fi, li) => {
                let f = &files[fi as usize];
                let l = f.lines[li as usize];
                (l.kind != Kind::Del && diffedit::editable(f)).then_some(Hit::Code(fi, l.new))
            },
            Row::Pair(fi, _, Some(rli)) => {
                let f = &files[fi as usize];
                let l = f.lines[rli as usize];
                (l.kind != Kind::Del && diffedit::editable(f)).then_some(Hit::Code(fi, l.new))
            },
            Row::Pair(_, _, None) => None,
            Row::Src(fi, n) => diffedit::editable(&files[fi as usize]).then_some(Hit::Code(fi, n)),
            Row::Note(_) | Row::Foot(_) | Row::Space => None,
        }
    }

    /// The line under the pointer; if none, or if the last motion was via keyboard, the first
    /// visible line of a hunk. Never a line outside the viewport.
    fn target(&self) -> Option<Target> {
        let set = self.set.as_ref()?;
        let at = |row: Row| match row {
            Row::Line(fi, li) => {
                let (file, li) = (fi as usize, li as usize);
                let f = set.files.get(file)?;
                let l = f.lines.get(li)?;
                let hunk = f.hunks.iter().position(|h| (h.first..h.end).contains(&li));
                let line = if l.new > 0 { l.new } else { l.old };
                Some(Target { file, hunk, line, snippet: f.text(l).trim().to_owned() })
            },
            Row::Pair(fi, lli, rli) => {
                let li = rli.or(lli)? as usize;
                let file = fi as usize;
                let f = set.files.get(file)?;
                let l = f.lines.get(li)?;
                let hunk = f.hunks.iter().position(|h| (h.first..h.end).contains(&li));
                let line = if l.new > 0 { l.new } else { l.old };
                Some(Target { file, hunk, line, snippet: f.text(l).trim().to_owned() })
            },
            // Unchanged context: can be commented on, but does not belong to any hunk.
            Row::Src(fi, line) | Row::Gap { file: fi, from: line, .. } => {
                let file = fi as usize;
                let src = set.files.get(file)?.source.as_ref();
                let snippet = src.map(|s| s.line(line).trim().to_owned()).unwrap_or_default();
                Some(Target { file, hunk: None, line, snippet })
            },
            Row::Header(_) | Row::Note(_) | Row::Foot(_) | Row::Space => None,
        };
        let pointed = self.pointer.filter(|_| !self.keyed).and_then(|(x, y)| self.row_under(x, y));
        if let Some(t) = pointed.and_then(at) {
            return Some(t);
        }
        let idx = self.row_at(self.scroll + HEADER + 1.5).min(self.rows.len());
        let end = self.scroll + self.view_rows();
        let is_line = |&i: &usize| matches!(self.rows[i], Row::Line(..));
        let below = (idx..self.rows.len()).take_while(|&i| self.ys[i] < end).find(is_line);
        let above = || (0..idx).rev().take_while(|&i| self.ys[i] >= self.scroll).find(is_line);
        at(self.rows[below.or_else(above)?])
    }

    /// The hunk that `s` would stage or `X` would discard right now: highlighted when drawing.
    fn target_hunk(&self) -> Option<(usize, usize)> {
        if self.is_page() || self.edit.is_some() {
            return None;
        }
        let t = self.target()?;
        Some((t.file, t.hunk?))
    }

    /// Discarding cannot be undone: the first `X` arms it and the second confirms it.
    fn hunk_action(&mut self, stage: bool) -> Intent {
        let target = self.target_hunk();
        let armed = self.armed.take();
        let Some((file, hunk)) = target else {
            return if armed.is_some() { Intent::Redraw } else { Intent::None };
        };
        if !stage && armed != target {
            self.armed = target;
            return Intent::Redraw;
        }
        Intent::ApplyHunk { file, hunk, stage }
    }

    /// Pointer has left the panel.
    pub fn leave(&mut self) -> bool {
        let target = self.target_hunk();
        self.pointer = None;
        self.hover.take().is_some() | self.retarget(target)
    }

    /// The target changed: if it differs from the armed hunk, disarm it.
    fn retarget(&mut self, before: Option<(usize, usize)>) -> bool {
        let now = self.target_hunk();
        if self.armed != now {
            self.armed = None;
        }
        now != before
    }

    fn start_comment(&mut self) -> Intent {
        if self.file.is_some() {
            return Intent::None;
        }
        let Some(Target { file, hunk, line, snippet }) = self.target() else { return Intent::None };
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(file)) else { return Intent::None };
        let hunk_ctx = hunk.and_then(|hi| f.hunks.get(hi)).map(|h| h.context.clone()).unwrap_or_default();
        self.comment_draft =
            Some(CommentDraft { path: f.path.clone(), line, hunk_ctx, snippet, text: String::new(), cursor: 0 });
        Intent::Redraw
    }

    fn comment_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let Some(d) = self.comment_draft.as_mut() else { return Intent::None };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.comment_draft = None;
                Intent::Redraw
            },
            Key::Named(NamedKey::Enter) => {
                let draft = self.comment_draft.take().unwrap();
                let body = draft.text.trim().to_owned();
                if !body.is_empty() {
                    self.comments.push(ReviewComment {
                        path: draft.path,
                        line: draft.line,
                        hunk_ctx: draft.hunk_ctx,
                        snippet: draft.snippet,
                        body,
                    });
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::Backspace) => {
                if d.cursor > 0 {
                    let prev = d.text[..d.cursor].char_indices().next_back().map_or(0, |(i, _)| i);
                    d.text.replace_range(prev..d.cursor, "");
                    d.cursor = prev;
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowLeft) => {
                if d.cursor > 0 {
                    d.cursor = d.text[..d.cursor].char_indices().next_back().map_or(0, |(i, _)| i);
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowRight) => {
                if d.cursor < d.text.len() {
                    d.cursor = d.text[d.cursor..].char_indices().nth(1).map_or(d.text.len(), |(i, _)| d.cursor + i);
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::Space) => {
                d.text.insert(d.cursor, ' ');
                d.cursor += 1;
                Intent::Redraw
            },
            _ if !mods.super_key() && !mods.control_key() => {
                if let Some(txt) = ev.text.as_deref() {
                    let clean: String = txt.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        d.text.insert_str(d.cursor, &clean);
                        d.cursor += clean.len();
                        return Intent::Redraw;
                    }
                }
                Intent::None
            },
            _ => Intent::None,
        }
    }

    /// Formats accumulated comments as a review block and clears the list.
    pub fn take_review_prompt(&mut self) -> Option<(String, usize)> {
        if self.comments.is_empty() {
            return None;
        }
        let comments = std::mem::take(&mut self.comments);
        let count = comments.len();
        Some((format_review_comments(&comments), count))
    }

    fn edit_index(&self) -> Option<usize> {
        self.file_index(&self.edit.as_ref()?.path)
    }

    /// Starts editing file `fi` with the cursor at `pos` (saves any previously edited file).
    fn begin_edit(&mut self, fi: usize, pos: Pos) -> Result<(), Intent> {
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(fi)) else { return Err(Intent::None) };
        if self.edit.as_ref().is_some_and(|e| e.path == f.path) {
            return Ok(());
        }
        if !diffedit::editable(f) {
            return Err(Intent::None);
        }
        if let Err(msg) = self.stop_edit() {
            return Err(Intent::Toast(msg));
        }
        let Some(set) = self.set.as_ref() else { return Err(Intent::None) };
        let f = &set.files[fi];
        match Edit::start(f, &set.root) {
            Ok(mut e) => {
                e.cur = e.clamp(pos);
                self.edit = Some(e);
                self.rebuild();
                Ok(())
            },
            Err(StartError::Stale) => Err(Intent::Stale(i18n::tf(S::DiffStale, &[&f.path]))),
            Err(StartError::Unsupported) => Err(Intent::None),
            Err(StartError::Io(e)) => Err(Intent::Toast(i18n::tf(S::DiffCantEdit, &[&f.path, &e]))),
        }
    }

    fn save(&mut self, mode: SaveMode) -> Result<bool, String> {
        let Some(e) = self.edit.as_mut() else { return Ok(false) };
        let result = match (&self.file, &self.set) {
            (Some(file), _) => e.save_file(file.target.as_ref().unwrap_or(&file.path), mode),
            (None, Some(s)) => e.save(&s.root, mode),
            (None, None) => return Ok(false),
        };
        result.map_err(|err| match err {
            SaveError::Changed => i18n::tf(S::DiffChangedOnDisk, &[&e.path]),
            SaveError::Deleted => i18n::tf(S::DiffDeletedOnDisk, &[&e.path]),
            SaveError::Io(msg) => i18n::tf(S::DiffSaveFailed, &[&e.path, &msg]),
        })
    }

    /// Stops editing and saves pending changes (`Ok(true)` if written). If saving fails,
    /// remains in edit mode and returns the error message.
    pub fn stop_edit(&mut self) -> Result<bool, String> {
        self.code.dismiss();
        if self.edit.is_none() {
            return Ok(false);
        }
        let saved = self.save(SaveMode::Automatic)?;
        if self.file.is_some() {
            // The file viewer remains editable.
            return Ok(saved);
        }
        self.edit = None;
        if self.drag == Some(Drag::Select) {
            self.drag = None;
        }
        self.rebuild();
        self.clamp();
        Ok(saved)
    }

    /// On exit when saving failed: saves a backup copy of the edits in `rescue`.
    pub fn rescue(&self) -> Option<std::io::Result<PathBuf>> {
        let e = self.edit.as_ref().filter(|e| e.dirty())?;
        Some(crate::rescue::keep(std::path::Path::new(&e.path), e.disk_text().as_bytes()))
    }

    /// Esc or click outside: saves and exits edit mode; if written, triggers a git diff reload.
    pub fn finish_edit(&mut self) -> Intent {
        match self.stop_edit() {
            Ok(true) if self.file.is_none() => Intent::Reload,
            Ok(_) => Intent::Redraw,
            Err(msg) => Intent::Toast(msg),
        }
    }

    /// `i`: start editing the first visible added line (or, if none, the first editable line).
    fn edit_here(&mut self) -> Intent {
        let Some(set) = self.set.as_ref() else { return Intent::None };
        let first = self.row_at(self.scroll + HEADER);
        let last = self.row_at(self.scroll + self.view_rows()).min(self.rows.len().saturating_sub(1));
        let mut pick = None;
        for row in &self.rows[first..=last] {
            let (fi, n, add) = match *row {
                Row::Line(fi, li) => {
                    let l = set.files[fi as usize].lines[li as usize];
                    if l.kind == Kind::Del {
                        continue;
                    }
                    (fi, l.new, l.kind == Kind::Add)
                },
                Row::Src(fi, n) => (fi, n, false),
                _ => continue,
            };
            if !diffedit::editable(&set.files[fi as usize]) {
                continue;
            }
            if add || pick.is_none() {
                pick = Some((fi as usize, n));
            }
            if add {
                break;
            }
        }
        let Some((fi, n)) = pick else { return Intent::None };
        let text = set.files[fi].source.as_ref().map_or("", |s| s.line(n));
        let col = text.len() - text.trim_start().len();
        match self.begin_edit(fi, Pos::new(n as usize - 1, col)) {
            Ok(()) => {
                self.reveal();
                Intent::Redraw
            },
            Err(i) => i,
        }
    }

    /// Row index for 1-based new line `line` of file `fi`, if currently visible.
    fn line_row(&self, fi: usize, line: u32) -> Option<usize> {
        let f = self.set.as_ref()?.files.get(fi)?;
        let &(h, e) = self.files.get(fi)?;
        (h..e).find(|&i| match self.rows[i] {
            Row::Line(_, li) => {
                let l = &f.lines[li as usize];
                l.kind != Kind::Del && l.new == line
            },
            Row::Src(_, n) => n == line,
            _ => false,
        })
    }

    /// Cursor line and its vertical viewport offset, to keep it anchored after an edit.
    fn keep(&self) -> Option<(u32, f32)> {
        if self.file.is_some() {
            return None;
        }
        let line = self.edit.as_ref()?.cur.line as u32 + 1;
        let r = self.line_row(self.edit_index()?, line)?;
        Some((line, self.ys[r] - self.scroll))
    }

    /// After a keystroke: if the text changed, recomputes the file diff and shifts expanded
    /// ranges with the lines; then keeps the cursor visible without shifting surrounding content.
    fn edited(&mut self, keep: Option<(u32, f32)>) {
        if self.file.is_some() {
            return self.page_edited(false);
        }
        let Some(fi) = self.edit_index() else { return };
        let (Some(e), Some(set)) = (self.edit.as_mut(), self.set.as_mut()) else { return };
        let splices = e.take_splices();
        if !splices.is_empty() {
            set.files[fi] = e.file_diff(&set.files[fi]);
            set.added = set.files.iter().map(|f| f.added).sum();
            set.removed = set.files.iter().map(|f| f.removed).sum();
            if let Some(v) = self.expanded.get_mut(&e.path) {
                for &(at, gone, added) in &splices {
                    shift_ranges(v, at, gone, added);
                }
            }
            self.rebuild();
            if let Some((line, off)) = keep {
                if let Some(r) = self.line_row(fi, line) {
                    self.scroll = self.ys[r] - off;
                }
            }
            self.clamp();
        }
        self.reveal();
    }

    /// Keeps the cursor visible: unfolds the file or context containing it and scrolls.
    fn reveal(&mut self) {
        let Some(fi) = self.edit_index() else { return };
        let Some(e) = self.edit.as_ref() else { return };
        let line = e.cur.line as u32 + 1;
        let col = diffedit::display_col(e.line(e.cur.line), e.cur.col);
        let path = e.path.clone();
        if self.set.as_ref().is_some_and(|s| self.collapsed(&s.files[fi])) {
            self.collapsed.insert(path.clone(), false);
            self.rebuild();
        }
        if self.line_row(fi, line).is_none() {
            let (h, end) = self.files[fi];
            let gap = self.rows[h..end].iter().find_map(|r| match *r {
                Row::Gap { from, to, .. } if from <= line && line < to => Some((from, to)),
                _ => None,
            });
            if let Some(g) = gap {
                self.expanded.entry(path).or_default().push(g);
                self.rebuild();
            }
        }
        let Some(row) = self.line_row(fi, line) else { return };
        let y = self.ys[row];
        let view = self.view_rows();
        if y < self.scroll + HEADER + 0.5 {
            self.scroll = y - HEADER - 0.5;
        } else if y + 1.5 > self.scroll + view {
            self.scroll = y + 1.5 - view;
        }
        self.clamp();
        let Some(f) = self.set.as_ref().and_then(|s| s.files.get(fi)) else { return };
        let g = self.geom(f);
        let cols = ((g.clip - g.code_x) / self.cell.0).floor().max(0.0) as usize;
        let hs = self.hscroll.floor() as usize;
        if col < hs {
            self.hscroll = col.saturating_sub(8) as f32;
        } else if cols > 8 && col + 2 > hs + cols {
            self.hscroll = (col + 8).saturating_sub(cols) as f32;
        }
    }

    // ───────────────────────── File viewer ─────────────────────────

    /// After a keystroke in the file viewer: updates rendered content to the edits and reveals the cursor.
    fn page_edited(&mut self, offer: bool) {
        let (Some(e), Some(file)) = (self.edit.as_mut(), self.file.as_mut()) else { return };
        let Some(Ok(src)) = &mut file.content else { return };
        if e.update_source(src, file.lang) {
            file.focus = None;
            self.code.changed(file, e, offer);
            file.mask = None;
            self.total = e.lines() as f32;
            self.request_analysis();
            self.clamp();
            self.find_refresh();
        }
        self.reveal_page();
    }

    /// File viewer geometry: same as the diff view, but without the sign column.
    fn page_geom(&self) -> Geom {
        let lines = self.edit.as_ref().map_or(1, Edit::lines) as u32;
        page_geom(self.body, lines, self.cell.0, self.scale)
    }

    /// Keeps the file viewer cursor visible (without letting the search box cover it).
    fn reveal_page(&mut self) {
        let Some(e) = self.edit.as_ref() else { return };
        let line = e.cur.line as f32;
        let col = diffedit::display_col(e.line(e.cur.line), e.cur.col);
        let view = self.view_rows();
        let top = if self.find.is_some() { 2.5 } else { 0.5 };
        if line < self.scroll + top {
            self.scroll = line - top;
        } else if line + 1.5 > self.scroll + view {
            self.scroll = line + 1.5 - view;
        }
        self.clamp();
        let g = self.page_geom();
        let cols = ((g.clip - g.code_x) / self.cell.0).floor().max(0.0) as usize;
        let hs = self.hscroll.floor() as usize;
        if col < hs {
            self.hscroll = col.saturating_sub(8) as f32;
        } else if cols > 8 && col + 2 > hs + cols {
            self.hscroll = (col + 8).saturating_sub(cols) as f32;
        }
    }

    /// Position in 1-based line `line` of the file viewer under `x`.
    fn page_pos(&self, x: f32, line: u32) -> Option<Pos> {
        let e = self.edit.as_ref()?;
        let i = (line as usize).clamp(1, e.lines()) - 1;
        let col = (x - self.page_geom().code_x) / self.cell.0 + self.hscroll.floor();
        Some(Pos::new(i, diffedit::byte_at(e.line(i), col.max(0.0))))
    }

    // ───────────────────────── Find in file ─────────────────────────

    /// Whether the search box is open and receiving keystrokes.
    pub fn finding(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.focused)
    }

    /// ⌘F in the file viewer: opens the search box with the selection (if single-line); if already
    /// open, returns focus to it.
    pub fn open_find(&mut self) -> Intent {
        self.code.dismiss();
        let Some(e) = self.edit.as_ref().filter(|_| self.file.is_some()) else { return Intent::None };
        if let Some(f) = self.find.as_mut() {
            f.focused = true;
            return Intent::Redraw;
        }
        let picked = e
            .selection()
            .filter(|(a, b)| a.line == b.line)
            .map(|(a, b)| e.line(a.line)[a.col..b.col].to_string())
            .unwrap_or_default();
        self.find = Some(Find {
            query: picked,
            opts: crate::search::SearchOptions::default(),
            hits: Vec::new(),
            current: None,
            focused: true,
        });
        self.find_refresh();
        self.find_pick();
        Intent::Redraw
    }

    /// Re-runs search across the entire text (when the query or content changes).
    fn find_refresh(&mut self) {
        let (Some(f), Some(e)) = (self.find.as_mut(), self.edit.as_ref()) else { return };
        f.hits.clear();
        f.current = None;
        let Some(needle) = Needle::with(&f.query, f.opts) else { return };
        for i in 0..e.lines() {
            let hits = &mut f.hits;
            let more = needle.each_in(e.line(i), &mut |r| {
                hits.push((i, r));
                hits.len() < SEARCH_CAP
            });
            if !more {
                break;
            }
        }
    }

    /// The first match starting at or after `from` (wrapping to the first if none).
    fn find_from(&self, from: Pos) -> Option<usize> {
        let f = self.find.as_ref().filter(|f| !f.hits.is_empty())?;
        let i = f.hits.partition_point(|(l, r)| Pos::new(*l, r.start) < from);
        Some(if i == f.hits.len() { 0 } else { i })
    }

    /// While typing a search query: picks the match from the start of the selection so the
    /// current match stays put while it still matches.
    fn find_pick(&mut self) {
        let Some(e) = self.edit.as_ref() else { return };
        let from = e.selection().map_or(e.cur, |(a, _)| a);
        let i = self.find_from(from);
        self.find_go(i);
    }

    /// Selects match `i` and scrolls it into view.
    fn find_go(&mut self, i: Option<usize>) {
        let Some(f) = self.find.as_mut() else { return };
        f.current = i;
        let Some((l, r)) = i.and_then(|i| f.hits.get(i)).cloned() else { return };
        if let Some(e) = self.edit.as_mut() {
            e.select(Pos::new(l, r.start), Pos::new(l, r.end));
        }
        self.reveal_page();
    }

    /// Whether the search box is open (even if keystrokes go to the file).
    pub fn find_open(&self) -> bool {
        self.find.is_some()
    }

    /// ⏎ / ⇧⏎ (and ⌘G / ⌘⇧G): next or previous match, wrapping around.
    pub fn find_step(&mut self, delta: i32) -> Intent {
        self.code.dismiss();
        let Some(f) = self.find.as_ref().filter(|f| !f.hits.is_empty()) else { return Intent::None };
        let n = f.hits.len() as i64;
        let i = match f.current {
            Some(c) => c as i64 + delta as i64,
            None => {
                let cur = self.edit.as_ref().map_or(Pos::default(), |e| e.cur);
                let next = self.find_from(cur).unwrap_or(0) as i64;
                if delta > 0 {
                    next
                } else {
                    next - 1
                }
            },
        };
        self.find_go(Some(i.rem_euclid(n) as usize));
        Intent::Redraw
    }

    fn find_close(&mut self) -> Intent {
        self.find = None;
        Intent::Redraw
    }

    /// Appends text to the search box (also handles IME input and ⌘V).
    pub fn find_text(&mut self, text: &str) -> Intent {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        let Some(f) = self.find.as_mut().filter(|f| f.focused && !clean.is_empty()) else { return Intent::None };
        f.query.push_str(&clean);
        self.find_refresh();
        self.find_pick();
        Intent::Redraw
    }

    fn find_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let Some(f) = self.find.as_mut() else { return Intent::None };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.find_close(),
            Key::Named(NamedKey::Enter) => self.find_step(if mods.shift_key() { -1 } else { 1 }),
            Key::Named(NamedKey::ArrowUp) => self.find_step(-1),
            Key::Named(NamedKey::ArrowDown) => self.find_step(1),
            Key::Named(NamedKey::Backspace) => {
                if mods.alt_key() {
                    let keep = f.query.trim_end().rfind(' ').map_or(0, |i| i + 1);
                    f.query.truncate(keep);
                } else {
                    f.query.pop();
                }
                self.find_refresh();
                self.find_pick();
                Intent::Redraw
            },
            Key::Named(NamedKey::Space) => self.find_text(" "),
            _ if !mods.control_key() && !mods.super_key() => match ev.text.as_deref() {
                Some(t) => self.find_text(t),
                None => Intent::None,
            },
            _ => Intent::None,
        }
    }

    /// File card bounds: (x, width).
    fn card(&self) -> (f32, f32) {
        let (cw, s) = (self.cell.0, self.scale);
        let mx = (cw * 1.5).round();
        (self.body.x + mx, self.body.w - 2.0 * mx - (6.0 * s).round())
    }

    fn geom(&self, f: &FileDiff) -> Geom {
        let (x, w) = self.card();
        Geom::new(x, w, f.digits, self.cell.0, self.scale.round().max(1.0))
    }

    /// Position in new line `line` of file `fi` under `x`.
    fn pos_at(&self, x: f32, fi: usize, line: u32) -> Option<Pos> {
        let f = self.set.as_ref()?.files.get(fi)?;
        let text = f.source.as_ref()?.line(line);
        let col = (x - self.geom(f).code_x) / self.cell.0 + self.hscroll.floor();
        Some(Pos::new(line as usize - 1, diffedit::byte_at(text, col.max(0.0))))
    }

    /// Position in the file being edited for the line under the pointer (while dragging).
    fn drag_pos(&self, x: f32, y: f32) -> Option<Pos> {
        if self.file.is_some() {
            let n = (self.scroll + (y - self.body.y) / self.cell.1).floor().max(0.0) as u32 + 1;
            return self.page_pos(x, n);
        }
        let fi = self.edit_index()? as u32;
        let i = self.row_at(self.scroll + (y - self.body.y) / self.cell.1);
        let n = match *self.rows.get(i)? {
            Row::Line(f, li) if f == fi => {
                let l = self.set.as_ref()?.files[fi as usize].lines[li as usize];
                (l.kind != Kind::Del).then_some(l.new)?
            },
            Row::Src(f, n) if f == fi => n,
            _ => return None,
        };
        self.pos_at(x, fi as usize, n)
    }

    /// Non-⌘ keys while editing.
    fn edit_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let (ctrl, alt, shift) = (mods.control_key(), mods.alt_key(), mods.shift_key());
        let page = (self.view_rows() - 3.0).max(1.0) as usize;
        let keep = self.keep();
        let named = match &ev.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        let visible = self.code.visible();
        if visible && !alt && !ctrl {
            match named {
                Some(NamedKey::ArrowDown | NamedKey::ArrowUp) => {
                    self.code.step(if named == Some(NamedKey::ArrowDown) { 1 } else { -1 });
                    return Intent::Redraw;
                },
                Some(NamedKey::Tab | NamedKey::Enter) if !shift => return self.accept(None),
                Some(NamedKey::Escape) => {
                    self.code.dismiss();
                    return Intent::Redraw;
                },
                _ => {},
            }
        }
        if named == Some(NamedKey::Escape) && self.code.detail.take().is_some() {
            return Intent::Redraw;
        }
        self.code.dismiss();
        if (ctrl && named == Some(NamedKey::Space)) || (alt && named == Some(NamedKey::Escape)) {
            return self.suggestions();
        }
        if named == Some(NamedKey::F8) {
            return self.problem(shift);
        }
        if named == Some(NamedKey::Backspace) && !alt && !ctrl && self.erase_pair() {
            self.edited(keep);
            return Intent::Redraw;
        }
        let Some(e) = self.edit.as_mut() else { return Intent::None };
        match named {
            Some(NamedKey::ArrowUp | NamedKey::ArrowDown) if alt && !ctrl => {
                e.move_lines(named == Some(NamedKey::ArrowDown), shift);
            },
            // In the file viewer, Esc closes the search box if open; otherwise closes the viewer (saving).
            Some(NamedKey::Escape) if self.find.is_some() => return self.find_close(),
            Some(NamedKey::Escape) if self.file.is_some() => return Intent::Close,
            Some(NamedKey::Escape) => return self.finish_edit(),
            Some(NamedKey::Enter) => e.newline(),
            Some(NamedKey::Tab) => e.indent(shift),
            Some(NamedKey::Backspace) => e.backspace(alt || ctrl),
            Some(NamedKey::Delete) => e.delete(alt),
            Some(NamedKey::ArrowLeft) => e.motion(if alt { Motion::WordLeft } else { Motion::Left }, shift),
            Some(NamedKey::ArrowRight) => e.motion(if alt { Motion::WordRight } else { Motion::Right }, shift),
            Some(NamedKey::ArrowUp) => e.motion(Motion::Up(1), shift),
            Some(NamedKey::ArrowDown) => e.motion(Motion::Down(1), shift),
            Some(NamedKey::PageUp) => e.motion(Motion::Up(page), shift),
            Some(NamedKey::PageDown) => e.motion(Motion::Down(page), shift),
            Some(NamedKey::Home) => e.motion(Motion::LineStart, shift),
            Some(NamedKey::End) => e.motion(Motion::LineEnd, shift),
            Some(NamedKey::Space) if !ctrl => e.insert(" "),
            _ if ctrl => {
                // macOS (Emacs-style) editing shortcuts.
                use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                let k = match ev.key_without_modifiers().as_ref() {
                    Key::Character(c) => c.to_lowercase(),
                    _ => return Intent::None,
                };
                match k.as_str() {
                    "a" => e.motion(Motion::LineStart, shift),
                    "e" => e.motion(Motion::LineEnd, shift),
                    "b" => e.motion(Motion::Left, shift),
                    "f" => e.motion(Motion::Right, shift),
                    "p" => e.motion(Motion::Up(1), shift),
                    "n" => e.motion(Motion::Down(1), shift),
                    "d" => e.delete(false),
                    "h" => e.backspace(false),
                    "k" => e.kill_line_end(),
                    _ => return Intent::None,
                }
            },
            _ => match ev.text.as_deref() {
                Some(s) if !s.is_empty() && !s.chars().all(char::is_control) => return self.type_code(s),
                _ => return Intent::None,
            },
        }
        if visible && named == Some(NamedKey::Backspace) {
            self.page_edited(true);
        } else {
            self.edited(keep);
        }
        Intent::Redraw
    }

    /// ⌘ shortcuts while editing (`key` as named by the App: "s", "←", "⌫"…). `paste`:
    /// clipboard text for ⌘V. Returns `None` if the shortcut does not apply to editing.
    pub fn edit_cmd(&mut self, key: &str, shift: bool, paste: Option<String>) -> Option<Intent> {
        if self.finding() {
            return match key {
                "v" => Some(paste.map_or(Intent::None, |p| self.find_text(&p))),
                "z" | "y" | "x" | "a" | "⌫" => Some(Intent::None),
                _ => None,
            };
        }
        self.code.dismiss();
        let keep = self.keep();
        let e = self.edit.as_mut()?;
        match key {
            "s" => {
                return Some(match self.save(SaveMode::Explicit) {
                    Ok(_) => Intent::Redraw,
                    Err(msg) => Intent::Toast(msg),
                })
            },
            "⏎" if self.file.is_some() => e.open_line(shift),
            "/" => {
                if let Some(marker) = syntax::detect(&e.path).comment() {
                    e.toggle_comment(marker);
                }
            },
            "z" | "y" if shift || key == "y" => {
                if !e.redo() {
                    return Some(Intent::None);
                }
            },
            "z" => {
                if !e.undo() {
                    return Some(Intent::None);
                }
            },
            "a" => e.select_all(),
            "c" => return Some(Intent::Clipboard(e.copy())),
            "x" => {
                let text = e.cut();
                self.edited(keep);
                return Some(Intent::Clipboard(text));
            },
            "v" => match paste.filter(|p| !p.is_empty()) {
                Some(p) => e.replace_selection(&p),
                None => return Some(Intent::None),
            },
            "←" => e.motion(Motion::LineStart, shift),
            "→" => e.motion(Motion::LineEnd, shift),
            "↑" => e.motion(Motion::FileStart, shift),
            "↓" => e.motion(Motion::FileEnd, shift),
            "⌫" => e.delete_line_start(),
            _ => return None,
        }
        self.edited(keep);
        Some(Intent::Redraw)
    }

    /// IME input text (dead keys, dictation) while editing.
    pub fn edit_text(&mut self, text: &str) -> Intent {
        self.code.dismiss();
        self.type_code(text)
    }

    /// Consecutive click count at the same location (1, 2, or 3).
    fn click_count(&mut self, x: f32, y: f32) -> u8 {
        let now = Instant::now();
        let near = |px: f32, py: f32| (x - px).abs() < 4.0 * self.scale && (y - py).abs() < 4.0 * self.scale;
        let n = match self.clicks {
            Some((t, px, py, n)) if now.duration_since(t) < MULTI_CLICK && near(px, py) => n % 3 + 1,
            _ => 1,
        };
        self.clicks = Some((now, x, y, n));
        n
    }

    // ───────────────────────── Mouse ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        if self.divider_hit(x, y) {
            return Some(Hit::Divider);
        }
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Mouse move: `None` if unrelated to the panel.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> Option<(Intent, CursorIcon)> {
        match self.drag {
            Some(Drag::Divider { from }) => {
                let want = self.content.x + self.content.w - x;
                return Some((self.drag_to(want, from), CursorIcon::ColResize));
            },
            Some(Drag::Thumb { grab }) => {
                let (track_y, track_h, thumb_h) = self.thumb_geometry();
                let free = (track_h - thumb_h).max(1.0);
                let t = ((y - grab - track_y) / free).clamp(0.0, 1.0);
                return Some((self.scroll_to(t * self.max_scroll()), CursorIcon::Default));
            },
            Some(Drag::Select) => {
                // Above or below the content area, scroll to keep extending the selection.
                let b = self.body;
                if y < b.y {
                    self.scroll_by(-((b.y - y) / self.cell.1).ceil());
                } else if y > b.y + b.h {
                    self.scroll_by(((y - b.y - b.h) / self.cell.1).ceil());
                }
                let yy = y.clamp(b.y, b.y + b.h - 1.0);
                if let Some(p) = self.drag_pos(x, yy) {
                    if let Some(e) = self.edit.as_mut() {
                        e.drag(p);
                    }
                }
                return Some((Intent::Redraw, CursorIcon::Text));
            },
            None => {},
        }
        if !self.contains(x, y) {
            return if self.leave() { Some((Intent::Redraw, CursorIcon::Default)) } else { None };
        }
        let target = self.target_hunk();
        if self.pointer != Some((x, y)) {
            self.pointer = Some((x, y));
            self.keyed = false;
        }
        let moved = self.retarget(target);
        let hit = self.hit_at(x, y);
        let icon = match hit {
            Some(Hit::Divider) => CursorIcon::ColResize,
            Some(
                Hit::Save
                | Hit::Search
                | Hit::Suggest
                | Hit::Undo
                | Hit::Redo
                | Hit::Problems
                | Hit::Suggestion(_)
                | Hit::Close
                | Hit::Maximize
                | Hit::Header(_)
                | Hit::Side(_)
                | Hit::Fold
                | Hit::Find(Some(_)),
            ) => CursorIcon::Pointer,
            Some(Hit::Code(..)) => CursorIcon::Text,
            Some(Hit::Gap(f, _)) => {
                let expandable =
                    self.set.as_ref().and_then(|s| s.files.get(f as usize)).is_some_and(|f| f.source.is_some());
                if expandable {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                }
            },
            _ => CursorIcon::Default,
        };
        // The space after the last line accepts clicks, but does not show its diagnostic.
        let hit = hit.filter(
            |h| !matches!(h,Hit::Code(_,n) if self.is_page() && y >= self.body.y + (*n as f32-self.scroll)*self.cell.1),
        );
        let intent = if hit != self.hover || moved {
            self.hover = hit;
            Intent::Redraw
        } else {
            Intent::None
        };
        Some((intent, icon))
    }

    /// Mouse press (`shift`: with ⇧, extending selection): `None` if outside the panel.
    pub fn press(&mut self, x: f32, y: f32, shift: bool) -> Option<Intent> {
        if !self.contains(x, y) {
            return None;
        }
        if self.folded {
            // Folded: drag the edge to open; clicking the tab opens it.
            return Some(match self.hit_at(x, y) {
                Some(Hit::Divider) => {
                    self.drag = Some(Drag::Divider { from: self.frac });
                    Intent::None
                },
                _ => self.unfold(),
            });
        }
        let was_focused = std::mem::replace(&mut self.focused, true);
        let was_armed = self.armed.take().is_some();
        let hit = self.hit_at(x, y);
        let focus = if was_focused && !was_armed && !self.code.visible() && self.code.detail.is_none() {
            Intent::None
        } else {
            Intent::Redraw
        };
        if !matches!(hit, Some(Hit::Suggestion(_))) {
            self.code.dismiss();
        }
        Some(match hit {
            Some(Hit::Undo | Hit::Redo) => self.edit_cmd("z", hit == Some(Hit::Redo), None).unwrap_or(focus),
            Some(Hit::Save) => self.edit_cmd("s", false, None).unwrap_or(focus),
            Some(Hit::Search) => self.open_find(),
            Some(Hit::Suggest) => self.suggestions(),
            Some(Hit::Problems) => self.problem(shift),
            Some(Hit::Suggestion(i)) => self.accept(Some(i)),
            Some(Hit::Divider) => {
                self.drag = Some(Drag::Divider { from: self.frac });
                focus
            },
            Some(Hit::Close) => Intent::Close,
            Some(Hit::Maximize) => self.toggle_maximized(),
            Some(Hit::Header(f)) => self.toggle_file(f as usize),
            Some(Hit::Gap(f, from)) => match self.expand_gap(f, from) {
                Intent::None => focus,
                i => i,
            },
            // Click in code: start editing there (double-click selects word; triple-click selects line).
            Some(Hit::Code(f, n)) => {
                let p = if self.file.is_some() { self.page_pos(x, n) } else { self.pos_at(x, f as usize, n) };
                let Some(p) = p else { return Some(focus) };
                let count = self.click_count(x, y);
                if let Some(f) = self.find.as_mut() {
                    f.focused = false;
                }
                if self.file.is_none() {
                    if let Err(i) = self.begin_edit(f as usize, p) {
                        return Some(if i == Intent::None { focus } else { i });
                    }
                }
                if let Some(e) = self.edit.as_mut() {
                    match count {
                        2 => e.select_word(p),
                        3 => e.select_line(p.line),
                        _ => e.place(p, shift),
                    }
                }
                self.drag = Some(Drag::Select);
                Intent::Redraw
            },
            Some(Hit::Side(f)) => match self.files.get(f as usize) {
                Some(&(h, _)) => {
                    self.scroll_to(self.ys[h] - TOP * 0.5);
                    Intent::Redraw
                },
                None => focus,
            },
            Some(Hit::Thumb) => {
                let (track_y, track_h, thumb_h) = self.thumb_geometry();
                let free = (track_h - thumb_h).max(1.0);
                let thumb_y = track_y + free * self.scroll / self.max_scroll().max(1e-3);
                self.drag = Some(Drag::Thumb { grab: y - thumb_y });
                Intent::Redraw
            },
            Some(Hit::Track) => {
                let (track_y, track_h, thumb_h) = self.thumb_geometry();
                let free = (track_h - thumb_h).max(1.0);
                let t = ((y - thumb_h / 2.0 - track_y) / free).clamp(0.0, 1.0);
                self.scroll_to(t * self.max_scroll());
                self.drag = Some(Drag::Thumb { grab: thumb_h / 2.0 });
                Intent::Redraw
            },
            Some(Hit::Find(Some(SearchButton::Case))) => {
                if let Some(f) = self.find.as_mut() {
                    f.opts.case = !f.opts.case;
                }
                self.find_refresh();
                self.find_pick();
                Intent::Redraw
            },
            Some(Hit::Find(Some(SearchButton::WholeWord))) => {
                if let Some(f) = self.find.as_mut() {
                    f.opts.word = !f.opts.word;
                }
                self.find_refresh();
                self.find_pick();
                Intent::Redraw
            },
            Some(Hit::Find(Some(SearchButton::Regex))) => {
                if let Some(f) = self.find.as_mut() {
                    f.opts.regex = !f.opts.regex;
                }
                self.find_refresh();
                self.find_pick();
                Intent::Redraw
            },
            Some(Hit::Find(Some(SearchButton::Prev))) => self.find_step(-1),
            Some(Hit::Find(Some(SearchButton::Next))) => self.find_step(1),
            Some(Hit::Find(Some(SearchButton::Close))) => self.find_close(),
            Some(Hit::Find(None)) => self.open_find(),
            // Only registered when folded (and folded already returned above).
            Some(Hit::SplitToggle) => {
                self.side_by_side = !self.side_by_side;
                self.rebuild();
                Intent::Redraw
            },
            Some(Hit::CommitBtn) => Intent::Git(Op::Commit(String::new())),
            Some(Hit::PushBtn) => Intent::Git(Op::Push),
            Some(Hit::Fold) | None => focus,
        })
    }

    /// Releases the button; true if dragging something in the panel.
    pub fn release(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Mouse wheel or trackpad, in pixels (positive = content down/right, matching winit).
    pub fn wheel(&mut self, dx: f32, dy: f32, x: f32, y: f32) -> Intent {
        let (cw, ch) = self.cell;
        if let Some(side) = self.side {
            if side.contains(x, y) {
                let n = self.set.as_ref().map(|s| s.files.len()).unwrap_or(0) as f32;
                let visible = (side.h / (ch * 1.6)).floor() - 1.0;
                let old = self.side_scroll;
                self.side_scroll = (self.side_scroll - dy / (ch * 1.6)).clamp(0.0, (n - visible).max(0.0));
                return if old != self.side_scroll { Intent::Redraw } else { Intent::None };
            }
        }
        if self.code.visible() && matches!(self.hit_at(x, y), Some(Hit::Suggestion(_))) {
            if dy != 0.0 {
                self.code.step(if dy < 0.0 { 1 } else { -1 });
            }
            return Intent::Redraw;
        }
        let target = self.target_hunk();
        self.pointer = Some((x, y));
        self.keyed = false;
        let a = self.scroll_by(-dy / ch);
        self.retarget(target);
        let b = if dx != 0.0 { self.hscroll_by(-dx / cw) } else { Intent::None };
        if a == Intent::Redraw || b == Intent::Redraw {
            Intent::Redraw
        } else {
            Intent::None
        }
    }

    /// (track y, track height, thumb height) of the scrollbar.
    fn thumb_geometry(&self) -> (f32, f32, f32) {
        let b = self.body;
        let pad = (3.0 * self.scale).round();
        let track_h = (b.h - 2.0 * pad).max(1.0);
        let view = self.view_rows();
        let thumb_h = (track_h * view / self.total.max(view)).max(28.0 * self.scale).min(track_h);
        (b.y + pad, track_h, thumb_h)
    }

    // ───────────────────────── Drawing ─────────────────────────

    /// Draws the panel. Returns the edit caret position (for IME).
    pub fn draw(&mut self, ctx: &mut Ctx, preedit: Option<&str>) -> Option<(f32, f32)> {
        self.hits.clear();
        self.code.redact = ctx.redact;
        if ctx.redact || !self.focused {
            self.code.dismiss();
        }
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        self.cell = (cw, ch);
        self.scale = s;
        let line = s.round().max(1.0);
        let pal = Pal::new(theme);
        let r = self.rect;
        if r.w <= 0.0 || r.h <= 0.0 {
            return None;
        }

        let divider = if matches!(self.drag, Some(Drag::Divider { .. })) {
            crate::draw::Grip::Drag
        } else if matches!(self.hover, Some(Hit::Divider)) {
            crate::draw::Grip::Hover
        } else {
            crate::draw::Grip::Rest
        };
        if self.folded {
            self.draw_folded(ctx, divider);
            return None;
        }

        // Opaque background: content scrolling behind bars does not bleed through.
        ctx.rect(L_TERM, r, pal.bg);

        let bar_h = (ch * 2.2).round();
        let foot_h = if self.focused && r.h > bar_h + 8.0 * ch { (ch * 1.8).round() } else { 0.0 };
        let mut body = Rect::new(r.x, r.y + bar_h, r.w, r.h - bar_h - foot_h);
        let nfiles = self.set.as_ref().map(|s| s.files.len()).unwrap_or(0);
        self.side = None;
        if self.covers && r.w >= 100.0 * cw && nfiles > 1 {
            let w = (r.w * 0.22).clamp(26.0 * cw, 44.0 * cw).round();
            self.side = Some(Rect::new(r.x, body.y, w, body.h));
            body.x += w;
            body.w -= w;
        }
        self.body = body;
        self.clamp();
        // When scrolling, folding, or reloading, the pointer stays still while the content underneath moves.
        let on_rows = matches!(self.hover, None | Some(Hit::Code(..) | Hit::Gap(..) | Hit::Header(_)));
        if let Some((x, y)) = self.pointer.filter(|_| on_rows && self.drag.is_none()) {
            self.hover = self.row_hit(x, y);
        }
        if !self.focused {
            self.armed = None;
        }

        self.draw_bar(ctx, &pal, Rect::new(r.x, r.y, r.w, bar_h));
        if !self.covers {
            draw_edge(ctx, r, divider);
        }
        if foot_h > 0.0 {
            self.draw_footer(ctx, &pal, Rect::new(r.x, r.y + r.h - foot_h, r.w, foot_h));
        }
        if let Some(draft) = &self.comment_draft {
            let ui_h = ctx.fonts.cell(font::UI).h;
            let sm_h = ctx.fonts.cell(font::UI | font::SMALL).h;
            let pad = (10.0 * s).round();
            let box_h = (sm_h + ui_h + 22.0 * s).round();
            let card = Rect::new(
                r.x + pad,
                (r.y + r.h - foot_h - box_h - pad).max(r.y + bar_h + pad),
                (r.w - 2.0 * pad).max(120.0 * s),
                box_h,
            );
            let bg = if theme.dark { Color::hex("#141414").unwrap() } else { theme.bg };
            ctx.rounded(
                L_PANE_UI,
                Rect::new(card.x - line, card.y - line, card.w + 2.0 * line, card.h + 2.0 * line),
                (8.0 * s).round(),
                theme.accent.alpha(0.6),
            );
            ctx.rounded(L_PANE_UI, card, (7.0 * s).round(), bg);
            let loc = format!("{}:{}", draft.path, draft.line);
            ctx.text(L_PANE_UI, card.x + pad, card.y + (6.0 * s).round(), &loc, theme.accent, font::UI | font::SMALL);
            let iy = card.y + sm_h + (11.0 * s).round();
            let avail = (card.w - 2.0 * pad).max(40.0 * s);
            if draft.text.is_empty() {
                let ph = ctx.fit(i18n::t(S::DiffCommentPlaceholder), avail, font::UI);
                ctx.text(L_PANE_UI, card.x + pad, iy, &ph, pal.muted, font::UI);
                ctx.frame.rect(L_PANE_UI, card.x + pad, iy, (1.5 * s).round(), ui_h, theme.accent);
            } else {
                let shown = ctx.fit(&draft.text, avail, font::UI);
                ctx.text(L_PANE_UI, card.x + pad, iy, &shown, pal.fg, font::UI);
                let prefix = &draft.text[..draft.cursor.min(draft.text.len())];
                let cx = (card.x + pad + ctx.text_width_in(prefix, font::UI)).min(card.x + card.w - pad);
                ctx.frame.rect(L_PANE_UI, cx.round(), iy, (1.5 * s).round(), ui_h, theme.accent);
            }
        }

        if self.file.is_some() {
            let caret = self.draw_source(ctx, &pal, preedit);
            self.draw_problem(ctx, &pal);
            self.draw_find(ctx);
            self.draw_suggestions(ctx, &pal, caret);
            self.draw_scrollbar(ctx);
            return caret.filter(|_| !self.finding());
        }

        let Some(set) = &self.set else {
            if self.loading {
                center_text(ctx, body, i18n::t(S::DiffLoading), None, &pal);
            }
            return None;
        };
        if let Some(e) = &set.error {
            center_text(ctx, body, e, Some(&set.label), &pal);
            return None;
        }
        if set.files.is_empty() {
            center_text(ctx, body, i18n::t(S::DiffClean), Some(i18n::t(S::DiffCleanDetail)), &pal);
            return None;
        }
        if let Some(side) = self.side {
            self.draw_side(ctx, &pal, side);
        }

        // Visible rows.
        let (card_x, card_w) = self.card();
        let radius = (6.0 * s).round();
        let top_px = body.y - self.scroll * ch;
        let ypx = |u: f32| (top_px + u * ch).round();
        let first = self.row_at(self.scroll);
        let bottom = body.y + body.h;
        let mut last = first;
        while last < self.rows.len() && ypx(self.ys[last]) < bottom {
            last += 1;
        }
        let hscroll = self.hscroll.floor() as usize;

        // Cards (frame and header) for visible files, drawn behind the lines.
        let mut seen = None;
        for i in first..last {
            let Some(fi) = self.rows[i].file() else { continue };
            if seen == Some(fi) {
                continue;
            }
            seen = Some(fi);
            let (h, e) = self.files[fi as usize];
            let top = ypx(self.ys[h]);
            let bot = ypx(self.ys[e - 1] + self.rows[e - 1].height());
            let top_c = top.max(body.y - 2.0 * radius);
            let bot_c = bot.min(bottom + 2.0 * radius);
            let card = Rect::new(card_x, top_c, card_w, bot_c - top_c);
            ctx.rounded(L_TERM, card, radius, theme.border);
            let inner = Rect::new(card.x + line, card.y + line, card.w - 2.0 * line, card.h - 2.0 * line);
            ctx.rounded(L_TERM, inner, (radius - line).max(0.0), pal.bg);
        }

        let editing = self.edit_index().map(|i| i as u32);
        let set = self.set.as_ref().unwrap();
        let edit = self.edit.as_ref();
        let focused = self.focused;
        let preedit = preedit.filter(|_| focused);
        let mut caret = None;
        // The hunk targeted by `s` or `X`: a bar in the margin, and tinted red if the next `X`
        // will discard it.
        let armed = self.armed.is_some();
        let marked = if focused && self.comment_draft.is_none() { self.target_hunk() } else { None };
        let target = marked.and_then(|(fi, hi)| {
            let h = set.files[fi].hunks.get(hi)?;
            Some((fi as u32, h.first as u32..h.end as u32))
        });
        let scratch = &mut self.scratch;
        let hits = &mut self.hits;
        let hover = self.hover;
        for i in first..last {
            let y = ypx(self.ys[i]);
            let row = self.rows[i];
            let Some(fi) = row.file() else { continue };
            let f = &set.files[fi as usize];
            let g = Geom::new(card_x, card_w, f.digits, cw, line);
            match row {
                Row::Header(_) => {
                    let collapsed = self.collapsed.get(&f.path).copied().unwrap_or(f.heavy);
                    let rect = Rect::new(card_x, y, card_w, HEADER * ch);
                    let hovered = hover == Some(Hit::Header(fi));
                    let state = edit.filter(|e| e.path == f.path).map(Edit::dirty);
                    draw_header(ctx, &pal, f, rect, (collapsed, hovered, state), L_TERM, radius);
                    if y + rect.h > body.y && y < bottom {
                        hits.push((clip(rect, body), Hit::Header(fi)));
                    }
                },
                Row::Pair(_, left_li, right_li) => {
                    let half = (g.inner_w / 2.0).floor();
                    let mid_x = g.inner_x + half;
                    let num_w = ((f.digits as f32).max(2.0) + 1.0) * cw;
                    let hscroll_cols = self.hscroll.floor().max(0.0) as usize;
                    let draw_half =
                        |ctx: &mut Ctx, scratch: &mut Vec<(u32, Tok)>, hx: f32, hw: f32, li: Option<u32>| {
                            let Some(li) = li else {
                                ctx.frame.rect(L_TERM, hx, y, hw, ch, pal.bg.mix(pal.fg, 0.015));
                                return;
                            };
                            let l = f.lines[li as usize];
                            let (bg, em, mark) = match l.kind {
                                Kind::Add => (Some(pal.add_bg), pal.add_em, pal.add),
                                Kind::Del => (Some(pal.del_bg), pal.del_em, pal.del),
                                Kind::Ctx => (None, pal.bg, pal.muted),
                            };
                            if let Some(bg) = bg {
                                ctx.frame.rect(L_TERM, hx, y, hw, ch, bg);
                                ctx.frame.rect(L_TERM, hx, y, (2.0 * s).round(), ch, mark);
                            }
                            let num = if l.kind == Kind::Del { l.old } else { l.new };
                            if num > 0 {
                                let snum = num.to_string();
                                let nx = hx + num_w - (snum.len() as f32 + 0.5) * cw;
                                ctx.text(L_TERM, nx, y, &snum, pal.faint, font::REGULAR);
                            }
                            let code_x = hx + num_w + 0.5 * cw;
                            let clip_x = hx + hw - 0.5 * cw;
                            let text = f.text(&l);
                            let hide: &[Range<usize>] = if ctx.redact { f.line_mask(li as usize) } else { &[] };
                            draw_code(
                                ctx,
                                &pal,
                                f.lang,
                                hide,
                                text,
                                l.state,
                                f.emph(&l),
                                em,
                                (code_x, y, clip_x),
                                hscroll_cols,
                                scratch,
                            );
                        };
                    draw_half(ctx, scratch, g.inner_x, half, left_li);
                    draw_half(ctx, scratch, mid_x + line, (g.inner_w - half - line).max(0.0), right_li);
                    ctx.frame.rect(L_TERM, mid_x, y, line, ch, theme.border);
                },
                Row::Line(_, li) => {
                    let l = f.lines[li as usize];
                    let (bg, em, mark) = match l.kind {
                        Kind::Add => (Some(pal.add_bg), pal.add_em, pal.add),
                        Kind::Del => (Some(pal.del_bg), pal.del_em, pal.del),
                        Kind::Ctx => (None, pal.bg, pal.muted),
                    };
                    let targeted = target.as_ref().is_some_and(|(tf, r)| *tf == fi && r.contains(&li));
                    let bg = if targeted && armed { Some(bg.unwrap_or(pal.bg).mix(pal.del, 0.2)) } else { bg };
                    let row_bg = bg.unwrap_or(pal.bg);
                    if let Some(bg) = bg {
                        ctx.frame.rect(L_TERM, g.inner_x, y, g.inner_w, ch, bg);
                    }
                    if l.kind != Kind::Ctx {
                        ctx.frame.rect(L_TERM, g.inner_x, y, (2.0 * s).round(), ch, mark);
                    }
                    if targeted {
                        let (w, color) = ((2.0 * s).round(), if armed { pal.del } else { pal.accent });
                        ctx.frame.rect(L_TERM, card_x - 2.0 * w, y, w, ch, color);
                    }
                    let (num, ncolor) = match l.kind {
                        // Like GitHub Desktop or Zed: removed lines have no number on the new side.
                        Kind::Del => (0, pal.del),
                        Kind::Add => (l.new, pal.add.alpha(0.85)),
                        Kind::Ctx => (l.new, pal.faint),
                    };
                    draw_number(ctx, &g, y, num, ncolor);
                    let sign = match l.kind {
                        Kind::Add => "+",
                        Kind::Del => "−",
                        Kind::Ctx => "",
                    };
                    if !sign.is_empty() {
                        ctx.text(L_TERM, g.sign_x, y, sign, mark.alpha(0.8), font::REGULAR);
                    }
                    let text = f.text(&l);
                    let hide: &[Range<usize>] = if ctx.redact { f.line_mask(li as usize) } else { &[] };
                    let cut = draw_code(
                        ctx,
                        &pal,
                        f.lang,
                        hide,
                        text,
                        l.state,
                        f.emph(&l),
                        em,
                        (g.code_x, y, g.clip),
                        hscroll,
                        scratch,
                    );
                    if cut {
                        fade(ctx, g.clip, y, ch, cw, row_bg);
                    }
                    if l.kind != Kind::Del && diffedit::editable(f) {
                        if y + ch > body.y && y < bottom {
                            hits.push((clip(Rect::new(g.inner_x, y, g.inner_w, ch), body), Hit::Code(fi, l.new)));
                        }
                        if let Some(e) = edit.filter(|_| editing == Some(fi)) {
                            let at = (y, hscroll, row_bg);
                            caret = draw_edit(ctx, e, l.new as usize - 1, &g, at, focused, preedit).or(caret);
                        }
                    }
                },
                Row::Src(_, n) => {
                    let src = f.source.as_ref().unwrap();
                    draw_number(ctx, &g, y, n, pal.faint);
                    let hide: &[Range<usize>] = if ctx.redact { f.source_mask(n) } else { &[] };
                    let cut = draw_code(
                        ctx,
                        &pal,
                        f.lang,
                        hide,
                        src.line(n),
                        src.state(n),
                        &[],
                        pal.bg,
                        (g.code_x, y, g.clip),
                        hscroll,
                        scratch,
                    );
                    if cut {
                        fade(ctx, g.clip, y, ch, cw, pal.bg);
                    }
                    if diffedit::editable(f) {
                        if y + ch > body.y && y < bottom {
                            hits.push((clip(Rect::new(g.inner_x, y, g.inner_w, ch), body), Hit::Code(fi, n)));
                        }
                        if let Some(e) = edit.filter(|_| editing == Some(fi)) {
                            let at = (y, hscroll, pal.bg);
                            caret = draw_edit(ctx, e, n as usize - 1, &g, at, focused, preedit).or(caret);
                        }
                    }
                },
                Row::Gap { from, to, hunk, .. } => {
                    let expandable = f.source.is_some();
                    let hovered = expandable && hover == Some(Hit::Gap(fi, from));
                    let rect = Rect::new(g.inner_x, y, g.inner_w, ch);
                    ctx.rect(L_TERM, rect, if hovered { pal.gap_hover } else { pal.gap_bg });
                    let icon_px = (ch * 0.8).round() as u32;
                    let ix = (g.num_end - icon_px as f32).round();
                    let iy = (y + (ch - icon_px as f32) / 2.0).round();
                    let icolor = if hovered { pal.fg } else { pal.muted };
                    if let Some(gl) = ctx.renderer.icon(Icon::Unfold, icon_px) {
                        ctx.frame.glyph(L_TERM, &gl, ix, iy, icolor);
                    }
                    let n = to - from;
                    let label = i18n::plural(n as usize, S::UnchangedLine1, S::UnchangedLinesN);
                    let max = ((g.clip - g.code_x) / cw).max(0.0) as usize;
                    let x = ctx.text(L_TERM, g.code_x, y, &truncate(&label, max), icolor, font::REGULAR);
                    let context = f.hunks.get(hunk as usize).map(|h| h.context.as_str()).unwrap_or("");
                    let used = label.chars().count() + 3;
                    if !context.is_empty() && max > used + 4 {
                        ctx.text(
                            L_TERM,
                            x + 2.0 * cw,
                            y,
                            &truncate(&ctx.shown(context), max - used),
                            pal.faint,
                            font::REGULAR,
                        );
                    }
                    if y + ch > body.y && y < bottom {
                        hits.push((clip(rect, body), Hit::Gap(fi, from)));
                    }
                },
                Row::Note(_) => {
                    let text = f.note.as_deref().unwrap_or(i18n::t(S::NothingToShow));
                    let ty = (y + (NOTE * ch - ch) / 2.0).round();
                    let max = ((g.clip - g.inner_x) / cw).max(0.0) as usize;
                    ctx.text(
                        L_TERM,
                        g.inner_x + 2.0 * cw,
                        ty,
                        &truncate(text, max.saturating_sub(2)),
                        pal.muted,
                        font::REGULAR,
                    );
                },
                Row::Foot(_) | Row::Space => {},
            }
        }

        // Sticky header of the file currently being read.
        if let Some(fi) = self.rows.get(first).and_then(|r| r.file()) {
            let (h, e) = self.files[fi as usize];
            let f = &set.files[fi as usize];
            let collapsed = self.collapsed.get(&f.path).copied().unwrap_or(f.heavy);
            let header_top = ypx(self.ys[h]);
            let hh = HEADER * ch;
            if header_top < body.y && !collapsed {
                let card_bot = ypx(self.ys[e - 1] + self.rows[e - 1].height());
                let y = body.y.min(card_bot - hh);
                if y + hh > body.y {
                    let rect = Rect::new(card_x, y, card_w, hh);
                    // Side borders of the card and background under the header.
                    ctx.rect(L_PANE_UI, Rect::new(card_x, y, card_w, hh), theme.border);
                    let hovered = self.hover == Some(Hit::Header(fi));
                    let state = self.edit.as_ref().filter(|e| e.path == f.path).map(Edit::dirty);
                    draw_header(ctx, &pal, f, rect, (false, hovered, state), L_PANE_UI, 0.0);
                    let r = clip(rect, body);
                    self.hits.push((r, Hit::Header(fi)));
                }
            }
        }

        self.draw_scrollbar(ctx);
        caret
    }

    /// Draws the file viewer contents, with selection, caret, and search matches.
    /// Returns the caret position (for IME).
    fn draw_source(&mut self, ctx: &mut Ctx, pal: &Pal, preedit: Option<&str>) -> Option<(f32, f32)> {
        let view_rows = self.view_rows();
        let file = self.file.as_mut().unwrap();
        let body = self.body;
        let src = match &file.content {
            Some(Ok(src)) if src.lines() > 0 => src,
            other => {
                let text = match other {
                    None => i18n::t(S::FileLoading),
                    Some(Err(error)) => error,
                    Some(Ok(_)) => i18n::t(S::EmptyFile),
                };
                center_text(ctx, body, text, None, pal);
                return None;
            },
        };
        let (cw, ch) = self.cell;
        let g = page_geom(body, src.lines(), cw, ctx.scale);
        let first = self.scroll.floor() as u32 + 1;
        let end = ((self.scroll + view_rows).ceil() as u32).min(src.lines());
        let rows = end.saturating_add(1).saturating_sub(first) as usize;
        if ctx.redact && file.mask.as_ref().is_none_or(|m| m.first != first || m.rows.len() != rows) {
            file.mask = Some(PageMask { first, rows: src.redactions(first, end, file.name()) });
        }
        let hscroll = self.hscroll as usize;
        let x_of = |col: usize| g.code_x + (col as f32 - hscroll as f32) * cw;
        let focused = self.focused && !self.find.as_ref().is_some_and(|f| f.focused);
        let preedit = preedit.filter(|_| focused);
        let mut caret = None;
        let find = self.find.as_ref();
        let mut k = find.map_or(0, |f| f.hits.partition_point(|(l, _)| *l + 1 < first as usize));
        for n in first..=end {
            let y = (body.y + ((n - 1) as f32 - self.scroll) * ch).round();
            let active = focused && self.edit.as_ref().is_some_and(|e| e.cur.line + 1 == n as usize);
            let focus = active || file.focus == Some(n as usize);
            if focus {
                ctx.frame.rect(
                    L_TERM,
                    body.x,
                    y,
                    body.w,
                    ch,
                    if active { pal.fg.alpha(0.045) } else { pal.accent.alpha(0.12) },
                );
            }
            let text = src.line(n);
            let problems = self.code.on_line(n as usize - 1);
            let number = if !problems.is_empty() {
                pal.del
            } else if focus {
                pal.accent
            } else {
                pal.faint
            };
            draw_number(ctx, &g, y, n, number);
            if let Some(e) = &self.edit {
                code::decorations(ctx, &g, (y, hscroll), text, e.indent_width(), problems);
            }
            // Search matches drawn behind the text; the current match is highlighted stronger.
            while let Some((_, r)) = find.and_then(|f| f.hits.get(k)).filter(|(l, _)| *l + 1 == n as usize) {
                let x0 = x_of(diffedit::display_col(text, r.start)).max(g.code_x);
                let x1 = x_of(diffedit::display_col(text, r.end)).min(g.clip);
                if x1 > x0 {
                    let current = find.is_some_and(|f| f.current == Some(k));
                    let theme = ctx.theme;
                    let color = if current { theme.search_current.alpha(0.55) } else { theme.search_match };
                    ctx.frame.rect(L_TERM, x0, y, x1 - x0, ch, color);
                }
                k += 1;
            }
            let hide =
                file.mask.as_ref().filter(|_| ctx.redact).map_or(&[][..], |m| m.rows[(n - first) as usize].as_slice());
            draw_code(
                ctx,
                pal,
                file.lang,
                hide,
                text,
                src.state(n),
                &[],
                pal.bg,
                (g.code_x, y, g.clip),
                hscroll,
                &mut self.scratch,
            );
            if let Some(e) = &self.edit {
                caret = draw_edit(ctx, e, n as usize - 1, &g, (y, hscroll, pal.bg), focused, preedit).or(caret);
                // Extend the last line to the bottom: clicking below the text jumps to the end.
                let h = if n == src.lines() { body.y + body.h - y } else { ch };
                let row = clip(Rect::new(body.x, y, body.w, h), body);
                if row.h > 0.0 {
                    self.hits.push((row, Hit::Code(0, n)));
                }
            }
        }
        caret
    }

    /// The search box card, top-right of the file (matching the terminal search box).
    fn draw_find(&mut self, ctx: &mut Ctx) {
        let Some(f) = &self.find else { return };
        let lay = crate::draw::search_layout(ctx.fonts, ctx.scale, self.body);
        let state = crate::draw::SearchBox {
            query: &f.query,
            opts: f.opts,
            count: f.hits.len(),
            index: f.current.map(|i| i + 1),
            hover: match self.hover {
                Some(Hit::Find(b)) => b,
                _ => None,
            },
            caret: f.focused && self.focused,
        };
        crate::draw::draw_search_box(ctx, &lay, &state, i18n::t(S::FileFindPlaceholder));
        self.hits.push((lay.rect, Hit::Find(None)));
        for (b, r) in lay.buttons {
            self.hits.push((r, Hit::Find(Some(b))));
        }
    }

    fn draw_scrollbar(&mut self, ctx: &mut Ctx) {
        let body = self.body;
        let s = ctx.scale;
        let view = self.view_rows();
        if self.total > view + 0.5 {
            let (ty, th, thumb_h) = self.thumb_geometry();
            let free = (th - thumb_h).max(0.0);
            let t = if self.max_scroll() > 0.0 { self.scroll / self.max_scroll() } else { 0.0 };
            let w = (6.0 * s).round();
            let x = body.x + body.w - w - (2.5 * s).round();
            let active = matches!(self.drag, Some(Drag::Thumb { .. })) || matches!(self.hover, Some(Hit::Thumb));
            let thumb = Rect::new(x, (ty + free * t).round(), w, thumb_h.round());
            ctx.rounded(L_PANE_UI, thumb, w / 2.0, ctx.theme.fg.alpha(if active { 0.38 } else { 0.16 }));
            let track = Rect::new(x - 4.0 * s, ty, w + 6.5 * s, th);
            self.hits.push((track, Hit::Track));
            self.hits.push((Rect::new(track.x, thumb.y, track.w, thumb.h), Hit::Thumb));
        }
    }

    /// Folded: a vertical tab like terminal panes, with the git icon and diff summary.
    fn draw_folded(&mut self, ctx: &mut Ctx, divider: crate::draw::Grip) {
        let r = self.rect;
        let mut label = self.file.as_ref().map_or(i18n::t(S::DiffTitle), FilePage::name).to_string();
        if let Some(set) = self.set.as_ref().filter(|s| s.error.is_none() && !s.files.is_empty()) {
            label = format!("{label}  +{} −{}", set.added, set.removed);
        }
        let f = crate::draw::Folded {
            rect: r,
            label: &label,
            agent: None,
            icon: if self.file.is_some() { Icon::File } else { Icon::Branch },
            status: Default::default(),
            done: None,
            hovered: self.hover == Some(Hit::Fold),
            floating: false,
        };
        crate::draw::draw_folded(ctx, &f, 0);
        draw_edge(ctx, r, divider);
        self.hits.push((r, Hit::Fold));
    }

    fn draw_bar(&mut self, ctx: &mut Ctx, pal: &Pal, bar: Rect) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        ctx.rect(L_UI, bar, pal.bg);
        ctx.frame.rect(L_UI, bar.x, bar.y + bar.h - line, bar.w, line, theme.border);
        let ty = (bar.y + (bar.h - ch) / 2.0).round();
        let dim = |c: Color| if self.focused { c } else { c.mix(pal.bg, 0.25) };

        // Buttons: close and maximize/restore.
        let bs = (bar.h * 0.68).round();
        let by = (bar.y + (bar.h - bs) / 2.0).round();
        let mut bx = bar.x + bar.w - bs - (8.0 * s).round();
        let buttons =
            [(Hit::Close, Icon::Close), (Hit::Maximize, if self.covers { Icon::Minimize } else { Icon::Maximize })];
        for (hit, icon) in buttons {
            let rect = Rect::new(bx, by, bs, bs);
            let hovered = self.hover == Some(hit);
            if hovered {
                ctx.rounded(L_UI, rect, (5.0 * s).round(), pal.hover);
            }
            let px = (bs * if icon == Icon::Close { 0.62 } else { 0.5 }).round() as u32;
            if let Some(g) = ctx.renderer.icon(icon, px) {
                let ix = (rect.x + (bs - px as f32) / 2.0).round();
                let iy = (rect.y + (bs - px as f32) / 2.0).round();
                ctx.frame.glyph(L_UI, &g, ix, iy, if hovered { pal.fg } else { pal.muted });
            }
            self.hits.push((rect, hit));
            bx -= bs + (2.0 * s).round();
        }
        let right = bx + bs - (6.0 * s).round();

        if let Some(file) = &self.file {
            let mut x = bar.x + 1.5 * cw;
            let mut end = right;
            let mid = bar.y + bar.h / 2.0;
            let sm = font::UI | font::SMALL;
            let sty = (mid - ctx.fonts.cell(sm).h / 2.0).round();
            if !self.code.problems.is_empty() && end - x > 24.0 * cw {
                let label = format!("{}   F8", i18n::plural(self.code.problems.len(), S::CodeProblem, S::CodeProblems));
                let w = ctx.text_width_in(&label, sm) + 2.0 * cw;
                let r = Rect::new(end - w, (mid - ch * 0.68).round(), w, (ch * 1.36).round());
                let alpha = if self.hover == Some(Hit::Problems) { 0.2 } else { 0.1 };
                ctx.rounded(L_UI, r, 5.0 * s, pal.del.alpha(alpha));
                ctx.text(L_UI, r.x + cw, sty, &label, pal.del, sm);
                self.hits.push((r, Hit::Problems));
                end -= w + cw;
            }
            if let Some(symbol) = file.icon.filter(|_| end - x > 8.0 * cw) {
                let size = (ch * 0.82).round();
                let (ink, own) = ctx.renderer.file_logo(symbol, ctx.theme.dark, size as u32);
                for glyph in [ink, own].into_iter().flatten() {
                    ctx.frame.glyph(L_UI, &glyph, x.round(), (mid - size / 2.0).round(), dim(pal.fg));
                }
                x += size + cw;
            }
            let dirty = self.edit.as_ref().is_some_and(Edit::dirty);
            let name_style = font::UI | font::BOLD;
            let name = ctx.fit(file.name(), end - x - if dirty { 2.0 * cw } else { 0.0 }, name_style);
            x = ctx.text(L_UI, x, (mid - ctx.fonts.cell(name_style).h / 2.0).round(), &name, dim(pal.fg), name_style);
            if dirty {
                let d = (6.0 * s).round();
                ctx.rounded(L_UI, Rect::new(x + cw, (mid - d / 2.0).round(), d, d), d / 2.0, pal.accent);
                x += cw + d;
            }
            if let Some(parent) = file.path.parent().and_then(|p| p.file_name()).filter(|_| end - x > 8.0 * cw) {
                let dir = ctx.fit_tail(&parent.to_string_lossy(), end - x - 2.0 * cw, sm);
                ctx.text(L_UI, x + 1.5 * cw, sty, &dir, pal.muted, sm);
            }
            return;
        }

        // Summary on the right: files, +added −removed.
        let mut stats: Vec<(String, Color)> = Vec::new();
        if let Some(set) = self.set.as_ref().filter(|s| s.error.is_none()) {
            let n = set.files.len();
            if n > 0 {
                stats.push((i18n::plural(n, S::Files1, S::FilesN), dim(pal.muted)));
                stats.push((format!("+{}", set.added), dim(pal.add)));
                stats.push((format!("−{}", set.removed), dim(pal.del)));
            }
        }
        let stats_w: f32 = stats.iter().map(|(t, _)| ctx.text_width(t) + cw).sum::<f32>();
        let mut stats_x = right - stats_w;
        // Left edge of what is already on the right.
        let mut sx = stats_x;

        // To their left, the view toggle, Commit and Push.
        if self.set.as_ref().is_some_and(|st| st.error.is_none()) {
            let sm = font::UI | font::SMALL;
            let sm_h = ctx.fonts.cell(sm).h;
            let pill_h = (bar.h * 0.62).round();
            let py = (bar.y + (bar.h - pill_h) / 2.0).round();
            let pty = (py + (pill_h - sm_h) / 2.0).round();
            let split_label = if self.side_by_side { i18n::t(S::DiffUnifiedBtn) } else { i18n::t(S::DiffSplitBtn) };
            let pills = [
                (Hit::PushBtn, i18n::t(S::DiffPushBtn), false),
                (Hit::CommitBtn, i18n::t(S::DiffCommitBtn), false),
                (Hit::SplitToggle, split_label, self.side_by_side),
            ];
            let mut px = sx - (6.0 * s).round();
            for (hit, label, active) in pills {
                let pw = (ctx.text_width_in(label, sm) + 12.0 * s).round();
                if px - pw < bar.x + 18.0 * cw {
                    break;
                }
                let pr = Rect::new(px - pw, py, pw, pill_h);
                let hovered = self.hover == Some(hit);
                let bg = if active {
                    pal.accent.alpha(0.22)
                } else if hovered {
                    pal.hover
                } else {
                    theme.fg.alpha(0.06)
                };
                ctx.rounded(L_UI, pr, (4.0 * s).round(), bg);
                let fg = if active {
                    pal.accent
                } else if hovered {
                    pal.fg
                } else {
                    pal.muted
                };
                ctx.text(L_UI, pr.x + (6.0 * s).round(), pty, label, fg, sm);
                self.hits.push((pr, hit));
                px -= pw + (4.0 * s).round();
            }
            sx = px;
        }

        // Branch and repository on the left.
        let mut x = bar.x + (cw * 1.5).round();
        if let Some(set) = &self.set {
            let room = ((sx - x) / cw).floor() as i32 - 3;
            if !set.branch.is_empty() && room > 6 {
                let icon_px = (ch * 0.95).min(bar.h * 0.6).round() as u32;
                if let Some(g) = ctx.renderer.icon(Icon::Branch, icon_px) {
                    let iy = (bar.y + (bar.h - icon_px as f32) / 2.0).round();
                    ctx.frame.glyph(L_UI, &g, x, iy, dim(pal.add));
                    x += icon_px as f32 + (cw * 0.6).round();
                }
                let b = truncate(&ctx.shown(&set.branch), (room as usize / 2).max(6));
                x = ctx.text(L_UI, x, ty, &b, dim(pal.fg), font::BOLD);
                x += cw * 1.5;
            }
            let room = ((sx - x) / cw).floor().max(0.0) as usize;
            if room > 4 {
                ctx.text(
                    L_UI,
                    x,
                    ty,
                    &truncate_left(&set.label, room.saturating_sub(1)),
                    dim(pal.muted),
                    font::REGULAR,
                );
            }
        } else {
            ctx.text(L_UI, x, ty, i18n::t(S::DiffTitle), dim(pal.fg), font::BOLD);
        }
        if sx > x {
            for (t, c) in &stats {
                stats_x = ctx.text(L_UI, stats_x, ty, t, *c, font::REGULAR) + cw;
            }
        }
    }

    fn draw_footer(&mut self, ctx: &mut Ctx, pal: &Pal, r: Rect) {
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        ctx.rect(L_UI, r, pal.bg);
        ctx.frame.rect(L_UI, r.x, r.y, r.w, line, ctx.theme.border);
        let mid_y = r.y + line + (r.h - line) / 2.0;
        let ty = (mid_y - ch / 2.0).round();
        let editing = [
            ("esc", i18n::t(S::DiffDone)),
            ("⌘S", i18n::t(S::DiffSave)),
            ("⌘Z", i18n::t(S::DiffUndo)),
            ("⇧⌘Z", i18n::t(S::DiffRedo)),
        ];
        let browsing = [
            ("↑↓", i18n::t(S::DiffScroll)),
            ("n p", i18n::t(S::DiffHunk)),
            ("c", i18n::t(S::DiffComment)),
            ("s", i18n::t(S::DiffStageHunk)),
            ("X", i18n::t(S::DiffDiscardHunk)),
            ("i", i18n::t(S::DiffEdit)),
            ("f", i18n::t(if self.covers { S::DiffDock } else { S::DiffExpand })),
            ("r", i18n::t(S::DiffReload)),
            ("esc", i18n::t(S::DiffClose)),
        ];
        let untracked = self.armed.is_some_and(|(fi, _)| {
            self.set.as_ref().and_then(|s| s.files.get(fi)).is_some_and(|f| f.status == Status::Untracked)
        });
        let discarding = [
            ("X", i18n::t(if untracked { S::DiffTrashAgain } else { S::DiffDiscardAgain })),
            ("esc", i18n::t(S::DiffKeep)),
        ];
        // The file viewer is directly editable: its shortcuts use ⌘.
        let expand = i18n::t(if self.covers { S::DiffDock } else { S::DiffExpand });
        if self.is_page() && self.editing() && !self.finding() {
            self.draw_code_footer(ctx, pal, r);
            return;
        }
        let read_only = [
            ("↑↓", i18n::t(S::DiffScroll)),
            ("⌘E", expand),
            ("⌘R", i18n::t(S::DiffReload)),
            ("esc", i18n::t(S::DiffClose)),
        ];
        let finding =
            [("⏎", i18n::t(S::DiffFindNext)), ("⇧⏎", i18n::t(S::DiffFindPrev)), ("esc", i18n::t(S::DiffClose))];
        let hints: &[(&str, &str)] = match (self.file.is_some(), self.edit.is_some()) {
            (true, _) if self.finding() => &finding,
            (true, _) => &read_only,
            (false, true) => &editing,
            (false, false) if self.armed.is_some() => &discarding,
            (false, false) => &browsing,
        };
        let mut x = r.x + (cw * 1.5).round();
        // If there are accumulated review comments, show the highlighted chip on the right.
        let mut end = r.x + r.w - cw;
        if !self.comments.is_empty() && self.file.is_none() {
            let label = if self.comments.len() == 1 {
                i18n::t(S::DiffReviewChipOne).to_owned()
            } else {
                i18n::tf(S::DiffReviewChip, &[&self.comments.len()])
            };
            let sm = font::UI | font::SMALL;
            let sm_h = ctx.fonts.cell(sm).h;
            let pad_x = (8.0 * s).round();
            let pw = (ctx.text_width_in(&label, sm) + 2.0 * pad_x).round();
            let ph = (sm_h + 6.0 * s).round();
            let pr = Rect::new(r.x + r.w - cw - pw, r.y + ((r.h - ph) / 2.0).round(), pw, ph);
            ctx.rounded(L_UI, pr, (5.0 * s).round(), ctx.theme.accent.alpha(0.22));
            ctx.text(L_UI, pr.x + pad_x, pr.y + ((ph - sm_h) / 2.0).round(), &label, ctx.theme.accent, sm);
            end = pr.x - cw;
        }
        for &(k, v) in hints {
            let kw = ctx.keys_width(k);
            let gap = (cw * 0.7).round();
            let w = kw + gap + ctx.text_width(v);
            if x + w > end {
                break;
            }
            ctx.keys(L_UI, k, x + kw, mid_y, pal.bg, pal.fg.alpha(0.85));
            x = ctx.text(L_UI, (x + kw + gap).round(), ty, v, pal.muted, font::REGULAR) + (cw * 1.8).round();
        }
    }

    fn draw_side(&mut self, ctx: &mut Ctx, pal: &Pal, r: Rect) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        let Some(set) = &self.set else { return };
        ctx.rect(L_UI, r, pal.side_bg);
        ctx.frame.rect(L_UI, r.x + r.w - line, r.y, line, r.h, theme.border);
        let row_h = (ch * 1.6).round();
        let pad = (cw * 1.2).round();
        let title_y = (r.y + (row_h - ch) / 2.0 + 4.0 * s).round();
        let x = ctx.text(L_UI, r.x + pad, title_y, i18n::t(S::DiffFiles), pal.muted, font::REGULAR);
        ctx.text(L_UI, x + cw, title_y, &set.files.len().to_string(), pal.faint, font::REGULAR);
        let list_y = r.y + row_h + 4.0 * s;
        let visible = ((r.y + r.h - list_y) / row_h).floor().max(0.0) as usize;
        let n = set.files.len();
        let current = self.current_file();
        // Always keep the current file in view.
        if let Some(c) = current {
            let c = c as f32;
            if c < self.side_scroll {
                self.side_scroll = c;
            } else if visible > 0 && c >= self.side_scroll + visible as f32 {
                self.side_scroll = c + 1.0 - visible as f32;
            }
        }
        self.side_scroll = self.side_scroll.clamp(0.0, n.saturating_sub(visible) as f32);
        let start = self.side_scroll.floor() as usize;
        for (k, fi) in (start..n).take(visible).enumerate() {
            let f = &set.files[fi];
            let y = list_y + k as f32 * row_h;
            let item = Rect::new(r.x + 4.0 * s, y, r.w - 8.0 * s - line, row_h);
            let is_cur = current == Some(fi);
            let hovered = self.hover == Some(Hit::Side(fi as u32));
            if is_cur {
                ctx.rounded(L_UI, item, (5.0 * s).round(), theme.accent.alpha(0.14));
            } else if hovered {
                ctx.rounded(L_UI, item, (5.0 * s).round(), pal.hover);
            }
            let ty = (y + (row_h - ch) / 2.0).round();
            let (letter, lc) = status_style(f.status, pal);
            ctx.text(L_UI, item.x + pad - 4.0 * s, ty, letter, lc, font::BOLD);
            let parts: Vec<(String, Color)> = [(f.added, "+", pal.add), (f.removed, "−", pal.del)]
                .into_iter()
                .filter(|(n, _, _)| *n > 0)
                .map(|(n, sign, c)| (format!("{sign}{n}"), c.alpha(0.8)))
                .collect();
            let counts_w = parts.iter().map(|(t, _)| ctx.text_width(t) + cw).sum::<f32>() - cw;
            let name_x = item.x + pad - 4.0 * s + 2.0 * cw;
            let end = item.x + item.w - pad - counts_w.max(0.0) - cw;
            let (dir, name) = split_path(&f.path);
            let name_t = ctx.fit(name, end - name_x, font::UI);
            let uy = (y + (row_h - ctx.fonts.cell(font::UI).h) / 2.0).round();
            let nx = ctx.text(L_UI, name_x, uy, &name_t, if is_cur { pal.fg } else { pal.fg.alpha(0.88) }, font::UI);
            if !dir.is_empty() && end - nx > 4.0 * cw {
                let d = ctx.fit_tail(dir, end - nx - cw, font::UI);
                ctx.text(L_UI, nx + cw, uy, &d, pal.faint, font::UI);
            }
            let mut cx = item.x + item.w - pad - counts_w.max(0.0);
            for (t, c) in &parts {
                cx = ctx.text(L_UI, cx, ty, t, *c, font::REGULAR) + cw;
            }
            self.hits.push((item, Hit::Side(fi as u32)));
        }
    }
}

/// Panel colors derived from the theme.
struct Pal {
    bg: Color,
    fg: Color,
    muted: Color,
    faint: Color,
    hover: Color,
    side_bg: Color,
    header_bg: Color,
    header_hover: Color,
    gap_bg: Color,
    gap_hover: Color,
    add: Color,
    del: Color,
    add_bg: Color,
    del_bg: Color,
    add_em: Color,
    del_em: Color,
    accent: Color,
    /// Modified files ("M"), in the theme's yellow.
    modified: Color,
    dark: bool,
}

impl Pal {
    fn new(t: &Theme) -> Pal {
        let bg = Color([t.bg.0[0], t.bg.0[1], t.bg.0[2], 1.0]);
        let k = if t.dark { 1.0 } else { 0.8 };
        let (add, del) = (t.success, t.error);
        Pal {
            bg,
            fg: t.fg,
            muted: t.muted,
            faint: t.muted.mix(bg, 0.4),
            hover: t.fg.alpha(0.07),
            side_bg: bg.mix(t.fg, 0.02 * k),
            header_bg: bg.mix(t.fg, 0.045 * k),
            header_hover: bg.mix(t.fg, 0.075 * k),
            gap_bg: bg.mix(t.fg, 0.03 * k),
            gap_hover: bg.mix(t.accent, 0.14),
            add,
            del,
            add_bg: bg.mix(add, 0.13 * k),
            del_bg: bg.mix(del, 0.13 * k),
            add_em: bg.mix(add, 0.34 * k),
            del_em: bg.mix(del, 0.34 * k),
            accent: t.accent,
            modified: t.ansi[3],
            dark: t.dark,
        }
    }

    /// Token color and style: Geist theme palette (see `syntax::paint`).
    fn tok(&self, lang: &Lang, t: Tok) -> (Color, u8) {
        syntax::paint(lang, t, self.dark)
    }
}

/// Columns of a code row inside the card.
struct Geom {
    inner_x: f32,
    inner_w: f32,
    num_end: f32,
    sign_x: f32,
    code_x: f32,
    clip: f32,
}

impl Geom {
    fn new(card_x: f32, card_w: f32, digits: u32, cw: f32, line: f32) -> Geom {
        let inner_x = card_x + line;
        let num_end = inner_x + (digits.max(2) as f32 + 1.5) * cw;
        let sign_x = num_end + cw;
        Geom {
            inner_x,
            inner_w: card_w - 2.0 * line,
            num_end: num_end.round(),
            sign_x: sign_x.round(),
            code_x: (sign_x + 2.0 * cw).round(),
            clip: (card_x + card_w - cw).round(),
        }
    }
}

/// File viewer geometry in `body` for `lines` lines: same as the diff view, but code starts
/// where the sign column would be.
fn page_geom(body: Rect, lines: u32, cw: f32, scale: f32) -> Geom {
    let digits = lines.max(1).ilog10() + 1;
    let mut g = Geom::new(body.x, body.w - cw, digits, cw, scale);
    g.code_x -= cw;
    g
}

/// Left edge of the docked panel: highlighted on hover or while dragging.
fn draw_edge(ctx: &mut Ctx, r: Rect, grip: crate::draw::Grip) {
    let line = ctx.scale.round().max(1.0);
    crate::draw::draw_grip(ctx, Rect::new(r.x, r.y, line, r.h), grip);
}

fn clip(r: Rect, to: Rect) -> Rect {
    let y0 = r.y.max(to.y);
    let y1 = (r.y + r.h).min(to.y + to.h);
    Rect::new(r.x, y0, r.w, (y1 - y0).max(0.0))
}

fn status_style(st: Status, pal: &Pal) -> (&'static str, Color) {
    let c = match st {
        Status::Modified => pal.modified,
        Status::Added | Status::Untracked => pal.add,
        Status::Deleted => pal.del,
        Status::Renamed => pal.accent,
    };
    (st.letter(), c)
}

fn split_path(p: &str) -> (&str, &str) {
    match p.rfind('/') {
        Some(i) => (&p[..i + 1], &p[i + 1..]),
        None => ("", p),
    }
}

/// Truncates from the left: `…/actions/`.
fn truncate_left(s: &str, max: usize) -> String {
    let w: usize = s.chars().map(|c| c.width().unwrap_or(0)).sum();
    if w <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut start = s.len();
    let mut used = 1;
    for (i, c) in s.char_indices().rev() {
        let cw = c.width().unwrap_or(0);
        if used + cw > max {
            break;
        }
        used += cw;
        start = i;
    }
    let mut out = String::with_capacity('…'.len_utf8() + s.len() - start);
    out.push('…');
    out.push_str(&s[start..]);
    out
}

fn draw_number(ctx: &mut Ctx, g: &Geom, y: f32, n: u32, color: Color) {
    if n == 0 {
        return;
    }
    let mut buf = [0u8; 10];
    let mut v = n;
    let mut i = buf.len();
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let t = std::str::from_utf8(&buf[i..]).unwrap_or("");
    let x = g.num_end - ctx.text_width(t);
    ctx.text(L_TERM, x, y, t, color, font::REGULAR);
}

/// `state`: (collapsed, hovered, editing: whether it has unsaved changes).
fn draw_header(
    ctx: &mut Ctx,
    pal: &Pal,
    f: &FileDiff,
    r: Rect,
    (collapsed, hovered, editing): (bool, bool, Option<bool>),
    layer: usize,
    radius: f32,
) {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let line = s.round().max(1.0);
    let fill = if hovered { pal.header_hover } else { pal.header_bg };
    // Header strip: top corners rounded (and bottom corners too when collapsed).
    let band = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - if collapsed { 2.0 * line } else { line });
    if radius > 0.0 {
        ctx.rounded(layer, band, (radius - line).max(0.0), fill);
        if !collapsed {
            ctx.rect(layer, Rect::new(band.x, band.y + band.h - radius, band.w, radius), fill);
        }
    } else {
        ctx.rect(layer, band, fill);
    }
    if !collapsed {
        ctx.frame.rect(layer, r.x, r.y + r.h - line, r.w, line, theme.border);
    }

    let ty = (r.y + (r.h - ch) / 2.0).round();
    let icon_px = (ch * 0.8).round() as u32;
    let mut x = r.x + cw;
    if let Some(g) = ctx.renderer.icon(if collapsed { Icon::ChevronRight } else { Icon::ChevronDown }, icon_px) {
        let iy = (r.y + (r.h - icon_px as f32) / 2.0).round();
        ctx.frame.glyph(layer, &g, x.round(), iy, if hovered { pal.fg } else { pal.muted });
    }
    x += icon_px as f32 + cw;

    // On the right: status and, if collapsed, how many lines are hidden.
    let mut right = r.x + r.w - cw * 1.5;
    let tag: Option<(String, Color)> = match f.status {
        Status::Added => Some((i18n::t(S::StatusNew).into(), pal.add)),
        Status::Untracked => Some((i18n::t(S::StatusUntracked).into(), pal.add.mix(pal.muted, 0.35))),
        Status::Deleted => Some((i18n::t(S::StatusDeleted).into(), pal.del)),
        Status::Renamed => Some((i18n::t(S::StatusRenamed).into(), pal.accent)),
        Status::Modified => None,
    };
    let lines_hint = (collapsed && !f.lines.is_empty()).then(|| {
        let n = f.lines.len();
        if f.heavy && n > 999 {
            i18n::tf(S::LinesN, &[&group(n)])
        } else {
            i18n::plural(n, S::Line1, S::LinesN)
        }
    });
    let edit_tag = editing.map(|dirty| match dirty {
        true => (format!("● {}", i18n::t(S::DiffUnsaved)), pal.accent),
        false => (i18n::t(S::DiffEditing).to_string(), pal.muted),
    });
    for (t, c) in edit_tag.into_iter().chain(lines_hint.map(|t| (t, pal.faint))).chain(tag) {
        let w = ctx.text_width(&t);
        if right - w < x + 16.0 * cw {
            continue;
        }
        right -= w;
        ctx.text(layer, right, ty, &t, c, font::REGULAR);
        right -= cw * 2.0;
    }

    // +N −M badge.
    let mut badge: Vec<(String, Color)> = Vec::new();
    if f.added > 0 {
        badge.push((format!("+{}", f.added), pal.add));
    }
    if f.removed > 0 {
        badge.push((format!("−{}", f.removed), pal.del));
    }
    if f.binary {
        badge = vec![("bin".into(), pal.muted)];
    }
    let badge_w: f32 = badge.iter().map(|(t, _)| ctx.text_width(t)).sum::<f32>()
        + cw * (badge.len().saturating_sub(1) as f32)
        + 1.6 * cw;

    // Path: muted directory and bold filename; if it doesn't fit, truncate the directory from the
    // left. For a rename, the previous path goes first and takes at most one third.
    let end = right - badge_w - 1.5 * cw;
    let (dir, name) = split_path(&f.path);
    let bold = font::UI | font::BOLD;
    let name_w = ctx.text_width_in(name, bold);
    let uy = (r.y + (r.h - ctx.fonts.cell(font::UI).h) / 2.0).round();
    if let Some(old) = f.old_path.as_deref().filter(|_| f.status == Status::Renamed && end - x > name_w + 8.0 * cw) {
        let t = ctx.fit_tail(&format!("{old} → "), ((end - x) / 3.0).min(end - x - name_w), font::UI);
        x = ctx.text(layer, x, uy, &t, pal.faint, font::UI);
    }
    if end - x > name_w + cw {
        let d = ctx.fit_tail(dir, end - x - name_w, font::UI);
        x = ctx.text(layer, x, uy, &d, pal.muted, font::UI);
    }
    x = ctx.text(layer, x, uy, &ctx.fit(name, end - x, bold), pal.fg, bold);

    if !badge.is_empty() {
        let bh = (ch * 1.25).round();
        let bx = (x + 1.2 * cw).round();
        let by = (r.y + (r.h - bh) / 2.0).round();
        let br = Rect::new(bx, by, badge_w.round(), bh);
        ctx.rounded(layer, br, (bh * 0.3).round(), theme.border);
        let inner = Rect::new(br.x + line, br.y + line, br.w - 2.0 * line, br.h - 2.0 * line);
        ctx.rounded(layer, inner, (bh * 0.3 - line).round().max(0.0), pal.bg);
        let mut tx = bx + 0.8 * cw;
        for (t, c) in &badge {
            tx = ctx.text(layer, tx, ty, t, *c, font::REGULAR) + cw;
        }
    }
}

/// 12345 → "12 345"
fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

/// Draws a syntax-highlighted line. `at` = (x, y, clip_x). Returns true if truncated.
#[allow(clippy::too_many_arguments)]
fn draw_code(
    ctx: &mut Ctx,
    pal: &Pal,
    lang: &Lang,
    hide: &[Range<usize>],
    text: &str,
    state: u8,
    emph: &[(u32, u32)],
    em_color: Color,
    at: (f32, f32, f32),
    hscroll: usize,
    spans: &mut Vec<(u32, Tok)>,
) -> bool {
    let (x0, y, clip) = at;
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    // In a .min.js file a single line can be megabytes long. The lexer only needs the
    // visible prefix plus a bit of context for the last token.
    let columns = ((clip - x0) / cw).max(0.0) as usize;
    let until = hscroll.saturating_add(columns).saturating_add(64);
    let prefix = if text.len() > until {
        let mut width = 0;
        let end = text
            .char_indices()
            .find(|&(_, c)| {
                if width >= until {
                    return true;
                }
                width += if c == '\t' { TAB - width % TAB } else { c.width().unwrap_or(0) };
                false
            })
            .map_or(text.len(), |(i, _)| i);
        &text[..end]
    } else {
        text
    };
    syntax::highlight(lang, prefix, state, spans);
    let radius = (2.0 * ctx.scale).round();
    let mut col = 0usize;
    let mut si = 0;
    let mut ei = 0;
    let mut em: Option<(f32, f32)> = None;
    let mut cut = false;
    for (ci, (bi, c)) in text.char_indices().enumerate() {
        let b = bi as u32;
        while si < spans.len() && b >= spans[si].0 {
            si += 1;
        }
        while ei < emph.len() && b >= emph[ei].1 {
            ei += 1;
        }
        let in_em = ei < emph.len() && b >= emph[ei].0;
        let w = if c == '\t' { TAB - col % TAB } else { c.width().unwrap_or(0) };
        if w == 0 {
            continue;
        }
        if col >= hscroll {
            let x = x0 + (col - hscroll) as f32 * cw;
            if x + w as f32 * cw > clip {
                cut = true;
                break;
            }
            if in_em {
                let e = em.get_or_insert((x, x));
                e.1 = x + w as f32 * cw;
            } else if let Some((a, b)) = em.take() {
                ctx.rounded(L_TERM, Rect::new(a, y, b - a, ch), radius, em_color);
            }
            if c != ' ' && c != '\t' {
                let tok = spans.get(si).map(|s| s.1).unwrap_or(Tok::Plain);
                let (color, style) = pal.tok(lang, tok);
                // Redacted in a uniform color: syntax highlighting would reveal its shape.
                let (c, color) = if crate::redact::hides(hide, ci) { ('•', pal.muted) } else { (c, color) };
                ctx.glyph(L_TERM, c, style, x, y, color);
            }
        } else if col + w > hscroll && in_em {
            em.get_or_insert((x0, x0));
        }
        col += w;
    }
    if let Some((a, b)) = em {
        ctx.rounded(L_TERM, Rect::new(a, y, b - a, ch), radius, em_color);
    }
    cut
}

/// Selection and caret for `line` of the file being edited. `at` = (y, horizontal scroll, row
/// background). Returns the caret position if it falls on this line.
fn draw_edit(
    ctx: &mut Ctx,
    e: &Edit,
    line: usize,
    g: &Geom,
    (y, hscroll, bg): (f32, usize, Color),
    focused: bool,
    preedit: Option<&str>,
) -> Option<(f32, f32)> {
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let text = e.line(line);
    let x_of = |col: usize| g.code_x + (col as f32 - hscroll as f32) * cw;
    if let Some((a, b)) = e.selection().filter(|(a, b)| a.line <= line && line <= b.line) {
        let c0 = if a.line == line { diffedit::display_col(text, a.col) } else { 0 };
        // Include the newline in the selection: one extra cell.
        let c1 = if b.line == line {
            diffedit::display_col(text, b.col)
        } else {
            diffedit::display_col(text, text.len()) + 1
        };
        let (x0, x1) = (x_of(c0).max(g.code_x), x_of(c1).min(g.clip));
        if x1 > x0 {
            let color = if focused { ctx.theme.selection } else { ctx.theme.selection.alpha(0.5) };
            ctx.frame.rect(L_TERM, x0, y, x1 - x0, ch, color);
        }
    }
    if e.cur.line != line {
        return None;
    }
    let mut x = x_of(diffedit::display_col(text, e.cur.col)).round();
    if x < g.code_x - 1.0 || x > g.clip {
        return None;
    }
    let line_w = s.round().max(1.0);
    // Active IME preedit (e.g., an accent waiting for its base letter), underlined on top.
    if let Some(p) = preedit.filter(|p| !p.is_empty()) {
        let w = ctx.text_width(p);
        ctx.frame.rect(L_DECOR, x, y, w, ch, bg);
        ctx.text(L_DECOR, x, y, p, ctx.theme.fg, font::REGULAR);
        ctx.frame.rect(L_DECOR, x, y + ch - line_w, w, line_w, ctx.theme.fg);
        x += w;
    }
    if focused {
        ctx.frame.rect(L_DECOR, x, y, (2.0 * s).round().max(1.0), ch, ctx.theme.cursor);
        Some((x, y))
    } else {
        ctx.frame.rect(L_DECOR, x, y, line_w, ch, ctx.theme.cursor.alpha(0.4));
        None
    }
}

/// Shifts expanded ranges `[from, to)` (1-based lines) after replacing `gone` lines with
/// `added` starting at 0-based line `at`: subsequent ranges shift up or down accordingly.
fn shift_ranges(v: &mut [(u32, u32)], at: usize, gone: usize, added: usize) {
    let (a, gone_end, new_end) = (at as i64 + 1, (at + 1 + gone) as i64, (at + 1 + added) as i64);
    let delta = added as i64 - gone as i64;
    for r in v.iter_mut() {
        let (s, e) = (r.0 as i64, r.1 as i64);
        let (s, e) = if e <= a {
            (s, e)
        } else if s >= gone_end {
            (s + delta, e + delta)
        } else {
            let s = s.min(a);
            (s, if e > gone_end { e + delta } else { new_end }.max(s + 1))
        };
        *r = (s.max(1) as u32, e.max(1) as u32);
    }
}

/// Fade gradient over the end of a clipped line.
fn fade(ctx: &mut Ctx, clip: f32, y: f32, ch: f32, cw: f32, bg: Color) {
    let steps = 8;
    let w = (2.5 * cw / steps as f32).ceil();
    let x0 = clip - steps as f32 * w;
    for k in 0..steps {
        let a = (k + 1) as f32 / steps as f32;
        ctx.frame.rect(L_DECOR, x0 + k as f32 * w, y, w, ch, bg.alpha(a * a));
    }
    ctx.frame.rect(L_DECOR, clip, y, cw, ch, bg);
}

fn center_text(ctx: &mut Ctx, r: Rect, title: &str, sub: Option<&str>, pal: &Pal) {
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let max = ((r.w / cw) as usize).saturating_sub(4).max(1);
    let lines = if sub.is_some() { 2.0 } else { 1.0 };
    let mut y = (r.y + (r.h - lines * ch * 1.4) / 2.0 - ch).round().max(r.y + ch);
    let t = truncate(title, max);
    let x = (r.x + (r.w - ctx.text_width(&t)) / 2.0).round();
    ctx.text(L_TERM, x, y, &t, pal.fg, font::BOLD);
    if let Some(sub) = sub {
        y += (ch * 1.4).round();
        let t = truncate_left(sub, max);
        let x = (r.x + (r.w - ctx.text_width(&t)) / 2.0).round();
        ctx.text(L_TERM, x, y, &t, pal.muted, font::REGULAR);
    }
}

/// Formats accumulated review comments into a structured prompt for the agent.
pub fn format_review_comments(comments: &[ReviewComment]) -> String {
    let mut out = String::from("Revisa y aplica estos comentarios sobre el diff actual:\n");
    for (i, c) in comments.iter().enumerate() {
        out.push_str(&format!("\n{}. `{}:{}`", i + 1, c.path, c.line));
        if !c.hunk_ctx.is_empty() {
            out.push_str(&format!(" ({})", c.hunk_ctx));
        }
        out.push('\n');
        if !c.snippet.is_empty() {
            out.push_str(&format!("   Código: `{}`\n", c.snippet));
        }
        out.push_str(&format!("   Comentario: {}\n", c.body));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::from_unified;

    /// 30-line file with changes on lines 10 and 25, plus an added file.
    fn view() -> DiffView {
        let src: String =
            (1..=30).map(|i| if i == 10 || i == 25 { format!("NUEVA {i}\n") } else { format!("l{i}\n") }).collect();
        let diff = "diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -7,7 +7,7 @@
 l7
 l8
 l9
-l10
+NUEVA 10
 l11
 l12
 l13
@@ -22,7 +22,7 @@
 l22
 l23
 l24
-l25
+NUEVA 25
 l26
 l27
 l28
diff --git a/b.txt b/b.txt
new file mode 100644
--- /dev/null
+++ b/b.txt
@@ -0,0 +1,2 @@
+uno
+dos
";
        let set = from_unified(diff, &[("a.txt", &src), ("b.txt", "uno\ndos\n")]);
        let mut v = DiffView::new();
        v.cell = (8.0, 16.0);
        v.rect = Rect::new(0.0, 0.0, 800.0, 160.0);
        v.body = Rect::new(0.0, 0.0, 800.0, 160.0); // 10 rows
        v.set_data(set);
        v
    }

    fn gaps(v: &DiffView) -> Vec<(u32, u32)> {
        v.rows
            .iter()
            .filter_map(|r| if let Row::Gap { from, to, .. } = r { Some((*from, *to)) } else { None })
            .collect()
    }

    /// File viewer with `path` already loaded from disk.
    fn open(path: &std::path::Path) -> DiffView {
        let mut v = DiffView::for_source(0, path.to_path_buf(), None);
        v.source_loaded(crate::source::load(path, &syntax::PLAIN));
        v
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_is_saved_to_its_target_or_read_only() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let (repo, outside) = (tmp.path().join("repo"), tmp.path().join("outside.txt"));
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "original\n").unwrap();
        std::fs::write(&outside, "original\n").unwrap();
        // Inside the repository, changes go to the target and the symlink remains a symlink.
        let link = repo.join("docs/CLAUDE.md");
        symlink("../AGENTS.md", &link).unwrap();
        let mut v = open(&link);
        v.edit.as_mut().unwrap().insert("new ");
        assert_eq!(v.stop_edit(), Ok(true));
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(), "new original\n");
        // A symlink pointing outside is read-only: nothing unsaved prevents closing.
        let link = repo.join("README.md");
        symlink(&outside, &link).unwrap();
        let mut v = open(&link);
        assert!(!v.editing() && matches!(v.file.as_ref().unwrap().content, Some(Ok(_))));
        assert_eq!(v.stop_edit(), Ok(false));
        // Outside a repository, the boundary is its containing directory.
        let link = tmp.path().join("link.txt");
        symlink("outside.txt", &link).unwrap();
        assert!(open(&link).editing());
    }

    #[test]
    fn edits_that_cannot_be_saved_leave_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rescue-me.txt");
        std::fs::write(&path, "original\r\n").unwrap();
        let mut v = open(&path);
        assert!(v.rescue().is_none());
        v.edit.as_mut().unwrap().insert("new ");
        // Changed externally: automatic save does not overwrite it, not even on exit.
        std::fs::write(&path, "other\n").unwrap();
        assert!(v.stop_edit().is_err());
        let copy = v.rescue().unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "new original\r\n");
        assert!(copy.to_str().unwrap().ends_with("-rescue-me.txt"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other\n");
        std::fs::remove_file(copy).unwrap();
    }

    #[test]
    fn rows_and_gaps() {
        let v = view();
        // Hidden context: before the first hunk, between the two hunks, and through the end.
        assert_eq!(gaps(&v), vec![(1, 7), (14, 22), (29, 31)]);
        assert_eq!(v.files.len(), 2);
        assert_eq!(v.changes.len(), 3);
        assert!(matches!(v.rows[0], Row::Header(0)));
    }

    #[test]
    fn expand_and_collapse() {
        let mut v = view();
        let before = v.rows.len();
        assert_eq!(v.expand_gap(0, 14), Intent::Redraw);
        assert_eq!(v.rows.len(), before - 1 + 8);
        assert_eq!(gaps(&v), vec![(1, 7), (29, 31)]);
        assert!(v.rows.contains(&Row::Src(0, 14)) && v.rows.contains(&Row::Src(0, 21)));
        // `e`: expand all context in the current file, and press again to collapse it.
        v.toggle_context();
        assert!(gaps(&v).is_empty());
        v.toggle_context();
        assert_eq!(gaps(&v).len(), 3);
        // Collapsing the first file leaves only its header.
        v.toggle_file(0);
        assert_eq!(v.files[0].1 - v.files[0].0, 1);
        v.toggle_file(0);
        assert!(v.files[0].1 - v.files[0].0 > 1);
    }

    /// Vertical center Y of the row matching `f`, at the current scroll position.
    fn y_of(v: &DiffView, f: impl Fn(Row) -> bool) -> f32 {
        let i = v.rows.iter().position(|&r| f(r)).unwrap();
        v.body.y + (v.ys[i] + 0.5 - v.scroll) * v.cell.1
    }

    #[test]
    fn hunk_actions_follow_what_is_under_the_pointer() {
        let mut v = view();
        (v.rect.h, v.body.h) = (640.0, 640.0);
        v.expand_gap(0, 14);
        let hunks = v.set.as_ref().unwrap().files[0].hunks.iter().map(|h| (h.first as u32, h.end as u32));
        let hunks: Vec<(u32, u32)> = hunks.collect();
        // Every diff row, including removed lines, belongs to its hunk.
        for (hi, &(first, end)) in hunks.iter().enumerate() {
            for li in first..end {
                let y = y_of(&v, |r| r == Row::Line(0, li));
                v.mouse_move(100.0, y);
                assert_eq!(v.target_hunk(), Some((0, hi)), "línea {li}");
            }
        }
        // Context in between belongs to no hunk, not even the line adjacent to the first.
        for n in 14..22 {
            let y = y_of(&v, |r| r == Row::Src(0, n));
            v.mouse_move(100.0, y);
            assert_eq!(v.target_hunk(), None);
            assert_eq!((v.hunk_action(true), v.hunk_action(false)), (Intent::None, Intent::None));
            assert_eq!(v.target().unwrap().line, n);
        }
    }

    #[test]
    fn scrolling_under_a_still_pointer_changes_the_hunk() {
        let mut v = view();
        let y = y_of(&v, |r| matches!(r, Row::Line(0, _)));
        v.mouse_move(100.0, y);
        assert_eq!(v.target_hunk(), Some((0, 0)));
        // The first hunk scrolls out of view above while the pointer stays still.
        v.wheel(0.0, -9.0 * 16.0, 100.0, y);
        assert_eq!(v.target_hunk(), Some((0, 1)));
        assert_eq!(v.hunk_action(true), Intent::ApplyHunk { file: 0, hunk: 1, stage: true });
        // With keyboard navigation, the top of the viewport wins over the stale pointer position.
        v.edge(false);
        v.mouse_move(100.0, y);
        assert_eq!(v.target_hunk(), Some((0, 0)));
        // Never target a hunk that is not visible.
        v.toggle_file(0);
        v.toggle_file(1);
        v.keyed = true;
        assert_eq!(v.target_hunk(), None);
    }

    #[test]
    fn hover_matches_the_row_after_scrolling() {
        let mut v = view();
        for scroll in 0..20 {
            v.scroll_to(scroll as f32);
            let y = 8.0 * 16.0 + 4.0;
            let Some(row) = v.row_under(100.0, y) else { continue };
            let i = v.rows.iter().position(|&r| r == row).unwrap();
            assert!((v.ys[i]..v.ys[i] + row.height()).contains(&(v.scroll + 8.25)));
            match v.row_hit(100.0, y) {
                Some(Hit::Code(0, n)) => assert!(matches!(row, Row::Line(0, li)
                    if v.set.as_ref().unwrap().files[0].lines[li as usize].new == n)),
                Some(Hit::Gap(0, from)) => assert!(matches!(row, Row::Gap { from: f, .. } if f == from)),
                _ => {},
            }
        }
        // Under the sticky header, the covered line is not targeted.
        v.scroll_to(6.0);
        assert_eq!(v.row_under(100.0, 4.0), Some(Row::Header(0)));
    }

    #[test]
    fn discarding_takes_a_second_press_on_the_same_hunk() {
        let mut v = view();
        (v.rect.h, v.body.h) = (640.0, 640.0);
        let first = y_of(&v, |r| r == Row::Line(0, 3));
        let second = y_of(&v, |r| r == Row::Line(0, 11));
        v.mouse_move(100.0, first);
        assert_eq!(v.hunk_action(false), Intent::Redraw);
        assert_eq!(v.armed, Some((0, 0)));
        // Targeting another hunk disarms it: the next press arms again.
        v.mouse_move(100.0, second);
        assert_eq!(v.armed, None);
        assert_eq!(v.hunk_action(false), Intent::Redraw);
        assert_eq!(v.hunk_action(false), Intent::ApplyHunk { file: 0, hunk: 1, stage: false });
        assert_eq!(v.armed, None);
        // Also when a new diff arrives: hunk indices are no longer valid.
        v.hunk_action(false);
        let again = view().set.take().unwrap();
        v.set_data(again);
        assert_eq!(v.armed, None);
        // Staging does not ask for confirmation.
        assert_eq!(v.hunk_action(true), Intent::ApplyHunk { file: 0, hunk: 1, stage: true });
    }

    #[test]
    fn navigation() {
        let mut v = view();
        assert_eq!(v.current_file(), Some(0));
        assert_eq!(v.jump_change(1), Intent::Redraw);
        let first = v.scroll;
        v.jump_change(1);
        assert!(v.scroll > first);
        v.jump_change(-1);
        assert_eq!(v.scroll, first);
        v.jump_file(1);
        assert_eq!(v.current_file(), Some(1));
        assert_eq!(v.current_path().as_deref(), Some("b.txt"));
        v.scroll_to(f32::MAX);
        assert_eq!(v.scroll, v.max_scroll());
        v.scroll_to(-5.0);
        assert_eq!(v.scroll, 0.0);
    }

    #[test]
    fn reload_keeps_place() {
        let mut v = view();
        v.jump_file(1);
        v.toggle_file(0);
        let path = v.current_path();
        // Same data again (as after a command): stays on the same file and keeps collapsed state.
        let again = view().set.take().unwrap();
        v.set_data(again);
        assert_eq!(v.current_path(), path);
        assert_eq!(v.files[0].1 - v.files[0].0, 1);
    }

    #[test]
    fn layout_split() {
        let mut v = DiffView::new();
        let content = Rect::new(0.0, 30.0, 1600.0, 900.0);
        let term = v.layout(content, 10.0, 30.0);
        assert!(!v.covers);
        assert_eq!(term.w + v.rect.w, 1600.0);
        // Narrow window: the panel covers everything and the terminal keeps its size.
        let term = v.layout(Rect::new(0.0, 30.0, 800.0, 900.0), 10.0, 30.0);
        assert!(v.covers);
        assert_eq!(term.w, 800.0);
        v.maximized = true;
        v.layout(content, 10.0, 30.0);
        assert!(v.covers && v.rect.w == 1600.0);
    }

    /// Drags the panel divider from its current position to `x` (and releases).
    fn drag(v: &mut DiffView, x: f32) -> Intent {
        let (bx, by) = (v.rect.x, v.rect.y + 100.0);
        v.press(bx, by, false).expect("el borde es del panel");
        let i = v.mouse_move(x, by).map_or(Intent::None, |(i, _)| i);
        v.release();
        let c = v.content;
        v.layout(c, 10.0, 30.0);
        i
    }

    #[test]
    fn folds_into_a_vertical_tab() {
        let mut v = DiffView::new();
        let content = Rect::new(0.0, 30.0, 1600.0, 900.0);
        v.layout(content, 10.0, 30.0);
        assert_eq!(v.rect.w, 800.0);

        // Down to the minimum (600) it stays open; past the midpoint to the tab, it folds.
        assert_eq!(drag(&mut v, 1600.0 - 400.0), Intent::Relayout);
        assert!(!v.folded && v.rect.w == 600.0);
        assert_eq!(drag(&mut v, 1600.0 - 200.0), Intent::Relayout);
        assert!(v.folded && !v.focused && !v.covers);
        assert_eq!(v.rect, Rect::new(1570.0, 30.0, 30.0, 900.0));
        let term = v.layout(content, 10.0, 30.0);
        assert_eq!(term.w, 1570.0);

        // Clicking the tab opens it at its pre-fold width and gives it focus.
        assert_eq!(v.press(1590.0, 300.0, false), Some(Intent::Relayout));
        v.layout(content, 10.0, 30.0);
        assert!(!v.folded && v.focused && v.rect.w == 600.0);

        // While folded, dragging its edge to the left also opens it.
        drag(&mut v, 1600.0 - 100.0);
        assert!(v.folded);
        assert_eq!(drag(&mut v, 1600.0 - 250.0), Intent::None);
        assert!(v.folded);
        assert_eq!(drag(&mut v, 1600.0 - 640.0), Intent::Relayout);
        assert!(!v.folded && v.focused && v.rect.w == 640.0);

        // ⌘E (or ⌘⌥→) also unfolds it.
        drag(&mut v, 1590.0);
        assert!(v.folded);
        assert_eq!(v.unfold(), Intent::Relayout);
        assert!(!v.folded && v.focused);
        assert_eq!(v.unfold(), Intent::Redraw);
    }

    #[test]
    fn edits_survive_reloads() {
        let root = std::env::temp_dir().join(format!("midterm-diffview-edit-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let src: String =
            (1..=30).map(|i| if i == 10 || i == 25 { format!("NUEVA {i}\n") } else { format!("l{i}\n") }).collect();
        std::fs::write(root.join("a.txt"), &src).unwrap();
        let mut v = view();
        v.set.as_mut().unwrap().root = root.clone();
        // Click at the end of line 12 (context) and type: it becomes a change.
        assert!(v.begin_edit(0, Pos::new(11, 3)).is_ok());
        assert_eq!(v.edit_text("!"), Intent::Redraw);
        let added = v.set.as_ref().unwrap().added;
        assert_eq!(added, 5);
        assert!(v.line_row(0, 12).is_some());
        // Another git load arrives (after a command): unsaved edits are preserved.
        let mut again = view().set.take().unwrap();
        again.root = root.clone();
        assert_eq!(v.set_data(again), None);
        assert!(v.editing());
        assert_eq!(v.set.as_ref().unwrap().added, added);
        // Finishing writes to disk and requests a diff reload.
        assert_eq!(v.finish_edit(), Intent::Reload);
        assert!(!v.editing());
        assert!(std::fs::read_to_string(root.join("a.txt")).unwrap().contains("l12!\n"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// File viewer for a file on disk, already loaded (opened at line 2).
    fn page(name: &str, text: &str) -> (DiffView, PathBuf) {
        let dir = tempfile::Builder::new().prefix(&format!("midterm-page-{name}-")).tempdir().unwrap().keep();
        let path = dir.join("notas.md");
        std::fs::write(&path, text).unwrap();
        let mut v = DiffView::for_source(0, path.clone(), Some(2));
        v.cell = (8.0, 16.0);
        v.rect = Rect::new(0.0, 0.0, 800.0, 160.0);
        v.body = Rect::new(0.0, 0.0, 800.0, 160.0);
        let lang = v.file.as_ref().unwrap().lang;
        v.source_loaded(crate::source::load(&path, lang));
        (v, path)
    }

    fn reload(v: &mut DiffView, path: &std::path::Path) {
        let lang = v.file.as_ref().unwrap().lang;
        v.source_loaded(crate::source::load(path, lang));
    }

    fn shown(v: &DiffView, n: u32) -> String {
        match &v.file.as_ref().unwrap().content {
            Some(Ok(src)) => src.line(n).to_string(),
            _ => panic!("sin contenido"),
        }
    }

    #[test]
    fn page_is_edited_directly() {
        let (mut v, path) = page("edit", "uno\n  dos\ntres\n");
        // Directly editable: cursor starts on the requested line, after indentation.
        assert!(v.editing());
        assert_eq!(v.edit.as_ref().unwrap().cur, Pos::new(1, 2));
        assert_eq!(v.edit_text("x"), Intent::Redraw);
        assert_eq!(shown(&v, 2), "  xdos");
        assert!(v.edit.as_ref().unwrap().dirty());
        // Reloading does not overwrite unsaved changes.
        reload(&mut v, &path);
        assert_eq!(shown(&v, 2), "  xdos");
        // ⌘S saves and stays in edit mode; Esc (on close) also saves.
        assert_eq!(v.edit_cmd("s", false, None), Some(Intent::Redraw));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\n  xdos\ntres\n");
        assert!(v.editing() && !v.edit.as_ref().unwrap().dirty());
        v.edit_text("y");
        assert_eq!(v.stop_edit(), Ok(true));
        assert!(v.editing());
        assert_eq!(v.finish_edit(), Intent::Redraw);
        // If changed externally on disk with no pending edits, reload shows the new content.
        std::fs::write(&path, "otro\n").unwrap();
        reload(&mut v, &path);
        assert_eq!(shown(&v, 1), "otro");
        assert_eq!(v.edit.as_ref().unwrap().line(0), "otro");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn keep_editing_empty_last_line_after_reload() {
        let (mut v, path) = page("eol", "uno\ndos");
        v.edit_cmd("↓", false, None);
        v.edit_text("\n");
        assert_eq!(v.stop_edit(), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\ndos\n");
        reload(&mut v, &path);
        assert_eq!(v.total, 3.0);
        v.edit_text("tres");
        assert_eq!(shown(&v, 3), "tres");
        assert_eq!(v.stop_edit(), Ok(true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\ndos\ntres");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn switching_repositories_cannot_discard_or_confirm_conflicting_edits() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a.txt");
        let mut v = view();
        let set = v.set.as_mut().unwrap();
        set.root = root.path().into();
        std::fs::write(&path, set.files[0].source.as_ref().unwrap().text()).unwrap();
        v.begin_edit(0, Pos::new(0, 0)).unwrap();
        v.edit_text("ours ");
        std::fs::write(&path, "external change\n").unwrap();
        for _ in 0..2 {
            assert!(v.set_data(view().set.take().unwrap()).is_some());
            assert_eq!(v.set.as_ref().unwrap().root, root.path());
            assert!(v.edit.as_ref().unwrap().dirty());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "external change\n");
        }
        assert_eq!(v.edit_cmd("s", false, None), Some(Intent::Redraw));
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("ours l1"));
    }

    #[test]
    fn closing_a_page_does_not_confirm_overwriting_an_external_change() {
        let (mut v, path) = page("conflict", "uno\ndos\n");
        v.edit_text("cambio ");
        std::fs::write(&path, "versión externa\n").unwrap();
        assert!(v.stop_edit().is_err());
        assert!(v.stop_edit().is_err());
        assert!(v.editing());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "versión externa\n");
        assert_eq!(v.edit_cmd("s", false, None), Some(Intent::Redraw));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\ncambio dos\n");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn read_only_page() {
        let (mut v, path) = page("ro", "uno\n");
        assert!(v.editing());
        let original = std::fs::metadata(&path).unwrap().permissions();
        let mut perms = original.clone();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();
        reload(&mut v, &path);
        assert!(!v.editing());
        assert_eq!(v.open_find(), Intent::None);
        std::fs::set_permissions(&path, original).unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn page_find() {
        let (mut v, path) = page("find", "uno\n  Dos\ndos y dos\n");
        assert_eq!(v.open_find(), Intent::Redraw);
        assert!(v.finding());
        v.find_text("dos");
        let f = v.find.as_ref().unwrap();
        assert_eq!(f.hits, vec![(1, 2..5), (2, 0..3), (2, 6..9)]);
        // First match from the cursor is selected.
        assert_eq!(f.current, Some(0));
        assert_eq!(v.edit.as_ref().unwrap().selection(), Some((Pos::new(1, 2), Pos::new(1, 5))));
        v.find_step(1);
        v.find_step(1);
        assert_eq!(v.find.as_ref().unwrap().current, Some(2));
        v.find_step(1);
        assert_eq!(v.find.as_ref().unwrap().current, Some(0));
        v.find_step(-1);
        assert_eq!(v.edit.as_ref().unwrap().selection(), Some((Pos::new(2, 6), Pos::new(2, 9))));
        // Uppercase triggers case-sensitive matching.
        v.find.as_mut().unwrap().query = "D".into();
        v.find_text("os");
        assert_eq!(v.find.as_ref().unwrap().hits, vec![(1, 2..5)]);
        // Closing leaves the last match selected: typing replaces it.
        v.find_close();
        v.edit_text("tres");
        assert_eq!(shown(&v, 2), "  tres");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn expanded_context_follows_edits() {
        let mut v = vec![(1, 5), (10, 20), (30, 31)];
        // Line 12 becomes three lines: everything after shifts down by two.
        shift_ranges(&mut v, 11, 1, 3);
        assert_eq!(v, vec![(1, 5), (10, 22), (32, 33)]);
        // Lines 2 to 4 are deleted: the first range shrinks and the rest shift up.
        shift_ranges(&mut v, 1, 3, 0);
        assert_eq!(v, vec![(1, 2), (7, 19), (29, 30)]);
    }

    #[test]
    fn helpers() {
        assert_eq!(truncate_left("src/actions/", 8), "…ctions/");
        assert_eq!(truncate_left("abc", 8), "abc");
        assert_eq!(split_path("src/a.rs"), ("src/", "a.rs"));
        assert_eq!(split_path("a.rs"), ("", "a.rs"));
        assert_eq!(group(12345), "12\u{2009}345");
        assert_eq!(group(999), "999");
    }
}
