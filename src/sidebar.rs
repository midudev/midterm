//! Agents sidebar: full-height panel on the left of the window (window traffic lights sit at its
//! top), showing agents from all tabs grouped by folder. At the top are the collapse toggle (which
//! stays in place in the tab bar when collapsed) and the header (`header`): new session and new
//! project actions, search input, and filters matching the home screen's vocabulary.
//!
//! The list itself comes from the agents pane (`SmartPane::draw_list`); this module provides the
//! header, handles filtering, and dispatches keyboard and mouse input, returning actions as `Intent`.
//!
//! At the bottom, two buttons switch views: active pane project files (`tree`, backed by
//! `crate::filetree`) and archived conversations (`archived`, backed by `crate::archive`), which
//! can be restored or deleted individually (the top trash button clears all after a second click).

mod accounts;
mod archived;
mod header;
mod tree;

use crate::agents::Agent;
use crate::usage::Account;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::agentstatus::State;
use crate::archive::Entry;
use crate::config::Color;
use crate::draw::Ctx;
use crate::font::{self, Fonts};
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_PANE_UI, L_TERM, L_TOP, L_UI};
use crate::smart::{self, AgentRow, Kind, SmartPane, Vis};

/// Duration for a row to fade in or out when searching or filtering (see `Vis`).
const FADE: Duration = Duration::from_millis(400);

/// List item (a row or the empty-state notice) transitioning in or out.
#[derive(Clone, Copy)]
struct Fade {
    /// Heading inward (for a row: matches the active filter and search query).
    shown: bool,
    /// Visibility at the moment direction changed (0–1), and when that happened.
    from: f32,
    since: Instant,
}

impl Fade {
    /// Already settled in its final visible or hidden state.
    fn new(shown: bool, now: Instant) -> Fade {
        Fade { shown, from: if shown { 1.0 } else { 0.0 }, since: now }
    }

    /// Transitions toward visible (`shown`) or hidden from its current position.
    fn toward(&mut self, shown: bool, now: Instant) {
        if self.shown != shown {
            *self = Fade { shown, from: self.amount(now), since: now };
        }
    }

    /// Current visibility (0–1). Advances at a constant rate even when reversed mid-way
    /// (easing is applied by `Vis::room` and `Vis::alpha`).
    fn amount(&self, now: Instant) -> f32 {
        if crate::anim::off() {
            return if self.shown { 1.0 } else { 0.0 };
        }
        let step = now.saturating_duration_since(self.since).as_secs_f32() / FADE.as_secs_f32();
        if self.shown {
            (self.from + step).min(1.0)
        } else {
            (self.from - step).max(0.0)
        }
    }

    fn settled(&self, now: Instant) -> bool {
        self.amount(now) == if self.shown { 1.0 } else { 0.0 }
    }
}

/// Which agents are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Waiting,
    Working,
}

const FILTERS: [Filter; 3] = [Filter::All, Filter::Waiting, Filter::Working];

impl Filter {
    fn label(self) -> &'static str {
        t(match self {
            Filter::All => S::SideFilterAll,
            Filter::Waiting => S::SideFilterWaiting,
            Filter::Working => S::SideFilterWorking,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Toggle,
    /// Top strip (next to the window buttons): drags the window.
    Top,
    Search,
    /// While searching: the esc key pill that clears the query.
    Clear,
    /// One of the filter tabs (index into `FILTERS`).
    Tab(usize),
    NewProject,
    NewSession,
    /// In archived/files view: return to agents.
    Back,
    /// Bottom bar: archived conversations (or, when active, return to agents).
    Archive,
    /// Bottom bar: project files (or, when active, return to agents).
    Files,
    /// In files view: collapse all folders.
    FoldAll,
    /// In archived view: delete all archived entries.
    EmptyArchive,
    Account(Agent),
    AccountDetail,
}

/// Active list view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Agents,
    Archived,
    Files,
}

/// Action the App must perform after a sidebar event.
#[derive(Debug, PartialEq)]
pub enum Intent {
    None,
    Redraw,
    Toggle,
    NewSession,
    NewProject,
    /// Click on the top strip: drag the window (or maximize on double-click).
    DragWindow,
    /// Return focus to the terminal.
    Unfocus,
    /// Action requested by the list (jump to an agent, stop it, ...).
    Smart(smart::Intent),
    /// Switched to archived view (reload entries from disk).
    ShowArchive,
    /// Restore an archived conversation.
    Restore(u64),
    /// Delete a single archived entry.
    Forget(u64),
    /// Clear the entire archive.
    EmptyArchive,
    /// Read project files on a background thread.
    FilesJob(crate::filetree::Job),
    /// Re-check the active pane's folder and refresh immediately.
    FilesSync,
    /// Open a file from the tree (in the viewer or its default app), or reveal it in Finder.
    OpenFile(PathBuf),
    RevealFile(PathBuf),
    /// A tree row was dropped outside the sidebar: insert/handle its path at the drop target.
    DropFile(PathBuf),
}

/// Minimum and maximum sidebar width when dragging its edge, in points.
const MIN_W: f32 = 220.0;
const MAX_W: f32 = 560.0;
/// When dragging below `MIN_W`, the inner content fades out until gone at this width
/// (right after the collapse button): releasing at or below this collapses the sidebar.
const CLOSE_W: f32 = 110.0;

/// Expanded sidebar width in pixels: either the user-dragged width (`chosen`, in points) or a
/// font-proportional default.
pub fn width(fonts: &Fonts, scale: f32, chosen: Option<f32>) -> f32 {
    match chosen {
        Some(pt) => (pt * scale).clamp(MIN_W * scale, MAX_W * scale).round(),
        None => (fonts.cell_w * 36.0).clamp(250.0 * scale, 340.0 * scale).round(),
    }
}

/// Visibility of the inner content at `w` pixels: 1 at `MIN_W`, 0 at `CLOSE_W`.
fn presence(w: f32, scale: f32) -> f32 {
    ((w - CLOSE_W * scale) / ((MIN_W - CLOSE_W) * scale)).clamp(0.0, 1.0)
}

/// Width and opacity of the content behind the edge. On release below the minimum, continue the
/// same drag fade whether collapsing or snapping back to the minimum.
fn content_layout(visible: f32, scale: f32, sliding: Option<f32>) -> (f32, f32) {
    let min = (MIN_W * scale).round();
    match sliding {
        Some(full) if full > min && full > visible => (full, (visible / full).powi(2)),
        _ if visible < min => (min, presence(visible, scale).powi(2)),
        _ => (visible, 1.0),
    }
}

/// Active drag of the sidebar's right edge.
#[derive(Clone, Copy, Debug)]
pub struct Resize {
    /// Pointer grab offset relative to the edge.
    grab: f32,
    /// Current width in pixels: follows the pointer even below `MIN_W`.
    pub live: f32,
}

/// Collapse/expand button: immediately after the window buttons (`inset`), matching the tab bar
/// button height.
pub fn toggle_rect(fonts: &Fonts, scale: f32, inset: f32) -> Rect {
    let h = crate::draw::bar_height(fonts, scale);
    let margin = (4.0 * scale).round();
    let side = h - 2.0 * margin;
    Rect::new(inset, margin, side, side)
}

/// Open on every new window, except during benchmark runs (every run must start identically).
/// `MIDTERM_SIDEBAR=1` or `0` overrides it.
pub fn open_by_default() -> bool {
    match std::env::var("MIDTERM_SIDEBAR") {
        Ok(v) => v == "1",
        Err(_) => std::env::var_os("MIDTERM_BENCH_SIZE").is_none(),
    }
}

/// Draws the collapse (`open`) or expand toggle. `badge`: colored dot in its corner indicating
/// waiting agents while collapsed.
pub fn draw_toggle(ctx: &mut Ctx, r: Rect, open: bool, over: bool, badge: Option<Color>) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let behind = if over { theme.chrome.mix(theme.fg, 0.08) } else { theme.chrome.mix(theme.fg, 0.04) };
    if over {
        ctx.rounded(L_UI, r, (6.0 * s).round(), behind);
    }
    let px = (r.h * 0.56).round();
    let (ix, iy) = ((r.x + (r.w - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round());
    let icon = if open { Icon::PanelLeftClose } else { Icon::PanelLeftOpen };
    if let Some(g) = ctx.renderer.icon(icon, px as u32) {
        ctx.frame.glyph(L_UI, &g, ix, iy, if over { theme.fg } else { theme.muted });
    }
    if let Some(c) = badge {
        let d = (px * 0.42).round();
        let ring = (1.5 * s).round().max(1.0);
        let (cx, cy) = (ix + px - d * 0.2, iy + d * 0.2);
        let outer = d + 2.0 * ring;
        ctx.rounded(L_UI, Rect::new(cx - outer / 2.0, cy - outer / 2.0, outer, outer), outer / 2.0, behind);
        ctx.rounded(L_UI, Rect::new(cx - d / 2.0, cy - d / 2.0, d, d), d / 2.0, c);
    }
}

pub struct Sidebar {
    pub open: bool,
    /// Width set by dragging its edge, in points (when `None`, `width` picks a default).
    pub chosen: Option<f32>,
    /// Active edge drag state.
    pub resize: Option<Resize>,
    /// Opening or closing animation (`rect` is the currently visible portion): target open width.
    /// Inner content lays out at this width behind the edge and fades, matching narrow drags.
    pub sliding: Option<f32>,
    /// Pointer is hovering over the resize edge (highlighted as draggable).
    pub edge_hover: bool,
    /// Holds keyboard focus (clicked or focused via ⇧⌘A).
    pub focused: bool,
    list: SmartPane,
    query: String,
    /// Typed text goes to the search box.
    searching: bool,
    filter: Filter,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Bounds of the list area (handled by the active list view).
    list_rect: Rect,
    /// Per-pane fade state for rows entering or leaving on search/filter (plus settled ones).
    fades: Vec<(usize, Fade)>,
    /// Fade state for the empty-results notice.
    empty: Fade,
    /// Last frame caught a transition mid-flight: at least one more frame is needed.
    moving: bool,
    /// Pointer is hovering over the expand toggle (drawn by App while collapsed).
    pub toggle_hover: bool,
    view: View,
    archived: archived::List,
    /// Trash button clicked once: a second click without leaving clears everything.
    armed: bool,
    /// Account whose detail popover is pinned open.
    account: Option<Agent>,
    strip: accounts::Strip,
    tree: tree::Tree,
    /// File currently open in the viewer (highlighted in the tree).
    pub open_file: Option<PathBuf>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Sidebar::new()
    }
}

impl Sidebar {
    pub fn new() -> Sidebar {
        Sidebar {
            open: open_by_default(),
            chosen: None,
            resize: None,
            sliding: None,
            edge_hover: false,
            focused: false,
            list: SmartPane::new(Kind::Agents),
            query: String::new(),
            searching: false,
            filter: Filter::All,
            hits: Vec::new(),
            hover: None,
            list_rect: Rect::default(),
            fades: Vec::new(),
            empty: Fade::new(false, Instant::now()),
            moving: false,
            toggle_hover: false,
            view: View::Agents,
            archived: archived::List::default(),
            armed: false,
            account: None,
            strip: accounts::Strip::default(),
            tree: tree::Tree::default(),
            open_file: None,
        }
    }

    /// Switches to `view`, or back to agents if already active (clears the search query since it
    /// belongs to the previous list).
    fn switch_view(&mut self, view: View) -> Intent {
        self.view = if self.view == view { View::Agents } else { view };
        self.query.clear();
        self.searching = false;
        self.armed = false;
        self.list.reset_selection();
        self.archived.reset();
        self.tree.reset();
        match self.view {
            View::Archived => Intent::ShowArchive,
            View::Files => Intent::FilesSync,
            View::Agents => Intent::Redraw,
        }
    }

    /// Returns to agents if currently viewing archived conversations (e.g. when none remain).
    pub fn show_agents(&mut self) {
        if self.view == View::Archived {
            self.switch_view(View::Archived);
        }
    }

    // ───────────────────────── Files ─────────────────────────

    /// Whether the files view is currently visible.
    pub fn files_shown(&self) -> bool {
        self.open && self.view == View::Files
    }

    /// ⇧⌘E: switches to files, or back to agents if already shown.
    pub fn toggle_files(&mut self) -> Intent {
        self.account = None;
        self.switch_view(View::Files)
    }

    /// Keeps the tree synced to the active pane's `cwd` (see `tree::Tree::sync`). Only active
    /// while the files view is shown.
    pub fn files_sync(&mut self, cwd: Option<&Path>, force: bool, now: Instant) -> Option<crate::filetree::Job> {
        if !self.files_shown() {
            return None;
        }
        self.tree.sync(cwd, force, now)
    }

    /// Next time the visible files should be refreshed.
    pub fn files_due(&self) -> Option<Instant> {
        self.files_shown().then(|| self.tree.due()).flatten()
    }

    pub fn files_expects(&self, gen: u64) -> bool {
        self.tree.expects(gen)
    }

    /// Applies a background file read: returns whether to redraw and any queued follow-up job.
    pub fn files_loaded(&mut self, l: crate::filetree::Loaded, now: Instant) -> (bool, Option<crate::filetree::Job>) {
        self.tree.loaded(l, now)
    }

    /// Root folder of the file tree.
    pub fn files_root(&self) -> Option<&Path> {
        self.tree.root()
    }

    /// Returns `(path, is_dir)` for a right-click inside the file tree.
    pub fn tree_item_at(&self, x: f32, y: f32) -> Option<(PathBuf, bool)> {
        if self.files_shown() {
            self.tree.item_at(x, y)
        } else {
            None
        }
    }

    fn tree_intent(&mut self, a: tree::Act) -> Intent {
        match a {
            tree::Act::None => Intent::None,
            tree::Act::Redraw => Intent::Redraw,
            tree::Act::Sync => Intent::FilesSync,
            tree::Act::Open(p) => Intent::OpenFile(p),
            tree::Act::Reveal(p) => Intent::RevealFile(p),
            tree::Act::Drop(p) => Intent::DropFile(p),
        }
    }

    /// A tree row is pressed and not yet released (either a click or the start of a drag).
    pub fn holding(&self) -> bool {
        self.tree.holding()
    }

    /// Actively dragging a tree row.
    pub fn dragging(&self) -> bool {
        self.tree.dragging()
    }

    /// Pointer moved while holding a tree row. Returns `true` if a redraw is needed.
    pub fn drag_move(&mut self, x: f32, y: f32, scale: f32) -> bool {
        self.tree.drag_move(x, y, scale)
    }

    /// Drops a pending row press that never received a release event.
    pub fn cancel_hold(&mut self) {
        self.tree.cancel_press();
    }

    /// Mouse button released while holding a tree row. `inside`: whether over the sidebar.
    pub fn release(&mut self, inside: bool) -> Intent {
        let a = self.tree.release(inside);
        self.tree_intent(a)
    }

    fn archived_intent(a: archived::Act) -> Intent {
        match a {
            archived::Act::None => Intent::None,
            archived::Act::Redraw => Intent::Redraw,
            archived::Act::Restore(id) => Intent::Restore(id),
            archived::Act::Forget(id) => Intent::Forget(id),
        }
    }

    /// Releases keyboard focus (the search query stays active as a filter).
    pub fn blur(&mut self) {
        self.account = None;
        self.focused = false;
        self.searching = false;
        // Without keyboard focus, highlight the active agent rather than the last selected row.
        self.list.clear_selection();
    }

    /// Whether the agent passes the active filter and search query (case-insensitive over topic,
    /// project folder, agent name, or status message).
    fn keeps_with(&self, a: &AgentRow, q: &str) -> bool {
        let st = a.status.state;
        let shown = match self.filter {
            Filter::All => true,
            Filter::Waiting => st == State::Waiting,
            Filter::Working => st == State::Working,
        };
        shown
            && (q.is_empty()
                || [
                    a.topic.as_deref(),
                    Some(a.project.as_str()),
                    Some(a.status.name.as_str()),
                    a.status.msg.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(q)))
    }

    /// Caret position in the search box when it has keyboard input (byte offset at end of query,
    /// so it blinks like the terminal cursor).
    pub fn caret(&self) -> Option<usize> {
        (self.open && self.focused && self.searching).then_some(self.query.len())
    }

    /// Whether any row is transitioning in or out (or the last frame caught one mid-flight),
    /// requiring another frame.
    pub fn animating(&self, now: Instant) -> bool {
        self.moving || self.unsettled(now)
    }

    fn unsettled(&self, now: Instant) -> bool {
        !self.empty.settled(now) || self.fades.iter().any(|(_, f)| !f.settled(now))
    }

    /// Computes current visibility for each agent in `agents`. Rows whose filter/search match
    /// changes start fading in or out; brand-new rows appear settled in place.
    fn track(&mut self, agents: &[AgentRow], now: Instant) -> Vec<Vis> {
        self.fades.retain(|(pane, _)| agents.iter().any(|a| a.pane == *pane));
        let q = self.query.trim().to_lowercase();
        let mut vis = Vec::with_capacity(agents.len());
        for a in agents {
            let shown = self.keeps_with(a, &q);
            let i = self.fades.iter().position(|(pane, _)| *pane == a.pane).unwrap_or_else(|| {
                self.fades.push((a.pane, Fade::new(shown, now)));
                self.fades.len() - 1
            });
            let f = &mut self.fades[i].1;
            f.toward(shown, now);
            vis.push(Vis { amount: f.amount(now), live: shown });
        }
        vis
    }

    fn changed(&mut self) -> Intent {
        self.list.reset_selection();
        self.archived.reset();
        self.tree.reset();
        // Searching files: need the full file list.
        if self.view == View::Files && !self.query.trim().is_empty() {
            if let Some(job) = self.tree.list_job(Instant::now()) {
                return Intent::FilesJob(job);
            }
        }
        Intent::Redraw
    }

    // ───────────────────────── Keyboard ─────────────────────────

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let named = match &ev.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        if self.account.is_some() && named == Some(NamedKey::Escape) {
            self.account = None;
            return Intent::Redraw;
        }
        if named == Some(NamedKey::Tab) {
            if let Some(next) = self.strip.next(self.account, mods.shift_key()) {
                self.account = Some(next);
                self.searching = false;
                return Intent::Redraw;
            }
        }
        if self.account.is_some() {
            return Intent::None;
        }
        // ← → switch filters (even while searching: the search box always appends at the end).
        if let (Some(NamedKey::ArrowLeft | NamedKey::ArrowRight), View::Agents) = (named, self.view) {
            let n = FILTERS.len();
            let i = FILTERS.iter().position(|f| *f == self.filter).unwrap_or(0);
            let step = if named == Some(NamedKey::ArrowRight) { 1 } else { n - 1 };
            self.filter = FILTERS[(i + step) % n];
            return self.changed();
        }
        let text_mods = !mods.control_key() && !mods.super_key();
        if self.searching {
            match named {
                Some(NamedKey::Escape) => {
                    if self.query.is_empty() {
                        self.searching = false;
                        return Intent::Redraw;
                    }
                    self.query.clear();
                    return self.changed();
                },
                Some(NamedKey::Backspace) => {
                    if mods.alt_key() || mods.control_key() {
                        let keep = self.query.trim_end().rfind(' ').map_or(0, |i| i + 1);
                        self.query.truncate(keep);
                    } else {
                        self.query.pop();
                    }
                    return self.changed();
                },
                // ↑ ↓ ⏎ continue navigating the list.
                Some(
                    NamedKey::ArrowUp
                    | NamedKey::ArrowDown
                    | NamedKey::Enter
                    | NamedKey::PageUp
                    | NamedKey::PageDown
                    | NamedKey::Home
                    | NamedKey::End,
                ) => {},
                _ => {
                    if let Some(s) = ev.text.as_deref().filter(|s| text_mods && !s.chars().any(char::is_control)) {
                        self.query.push_str(s);
                        return self.changed();
                    }
                    return Intent::None;
                },
            }
        }
        if named == Some(NamedKey::Escape) {
            // In archived or files view, Esc returns to agents.
            return match self.view {
                View::Agents => Intent::Unfocus,
                v => self.switch_view(v),
            };
        }
        // "/" opens the search box, as in many list UIs.
        if text_mods && ev.key_without_modifiers().as_ref() == Key::Character("/") {
            self.searching = true;
            return Intent::Redraw;
        }
        if self.view == View::Archived {
            return Self::archived_intent(self.archived.key(ev, mods));
        }
        if self.view == View::Files {
            let a = self.tree.key(ev, mods, self.query.trim());
            return self.tree_intent(a);
        }
        match self.list.key(ev, mods) {
            smart::Intent::Unfocus => Intent::Unfocus,
            i => Intent::Smart(i),
        }
    }

    /// ⌘ shortcuts while the sidebar is focused: ⌘⌫ clears the search (⌘F searches the pane,
    /// while ⇧⌘F searches agents). Returns `None` to let the App handle it.
    pub fn cmd_key(&mut self, ev: &KeyEvent) -> Option<Intent> {
        if ev.logical_key == Key::Named(NamedKey::Backspace) {
            self.query.clear();
            return Some(self.changed());
        }
        None
    }

    /// Opens the agents search box (⇧⌘F).
    pub fn focus_search(&mut self) {
        self.account = None;
        self.searching = true;
    }

    /// Inserts text (IME or paste) into the search box. Returns `None` if not currently searching.
    pub fn type_text(&mut self, s: &str) -> Option<Intent> {
        if !self.searching {
            return None;
        }
        self.query.extend(s.chars().filter(|c| !c.is_control()));
        Some(self.changed())
    }

    // ───────────────────────── Mouse ─────────────────────────

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// Click at (`x`, `y`); `cmd`: whether ⌘ is held.
    pub fn press(&mut self, x: f32, y: f32, cmd: bool) -> Intent {
        let hit = self.hit_at(x, y);
        if hit != Some(Hit::AccountDetail) {
            self.account = None;
        }
        match hit {
            // The detail card opens on hover: clicking just scrolls the account fully into view.
            Some(Hit::Account(a)) => {
                self.strip.show(a);
                self.focused = true;
                self.searching = false;
                Intent::Redraw
            },
            Some(Hit::AccountDetail) => Intent::None,
            Some(Hit::Toggle) => Intent::Toggle,
            Some(Hit::Top) => Intent::DragWindow,
            Some(Hit::Search) => {
                self.focused = true;
                self.searching = true;
                Intent::Redraw
            },
            Some(Hit::Clear) => {
                self.focused = true;
                if self.query.is_empty() {
                    self.searching = false;
                    Intent::Redraw
                } else {
                    self.query.clear();
                    self.changed()
                }
            },
            Some(Hit::Tab(i)) => {
                self.focused = true;
                self.filter = FILTERS[i];
                self.changed()
            },
            Some(Hit::NewProject) => Intent::NewProject,
            Some(Hit::NewSession) => Intent::NewSession,
            Some(Hit::Archive) => {
                self.focused = true;
                self.switch_view(View::Archived)
            },
            Some(Hit::Files) => {
                self.focused = true;
                self.switch_view(View::Files)
            },
            Some(Hit::Back) => {
                self.focused = true;
                let v = self.view;
                self.switch_view(v)
            },
            Some(Hit::FoldAll) => {
                self.focused = true;
                self.tree.fold_all();
                Intent::Redraw
            },
            Some(Hit::EmptyArchive) => {
                self.focused = true;
                if std::mem::take(&mut self.armed) {
                    Intent::EmptyArchive
                } else {
                    self.armed = true;
                    Intent::Redraw
                }
            },
            None if self.list_rect.contains(x, y) && self.view == View::Archived => {
                self.focused = true;
                self.searching = false;
                Self::archived_intent(self.archived.press(x, y))
            },
            None if self.list_rect.contains(x, y) && self.view == View::Files => {
                self.focused = true;
                self.searching = false;
                let a = self.tree.press(x, y, cmd);
                self.tree_intent(a)
            },
            None if self.list_rect.contains(x, y) => {
                self.focused = true;
                self.searching = false;
                match self.list.press(x, y) {
                    smart::Intent::None => Intent::Redraw,
                    i => Intent::Smart(i),
                }
            },
            None => {
                self.focused = true;
                Intent::Redraw
            },
        }
    }

    /// Middle-click: archives the agent under the pointer.
    pub fn middle_press(&mut self, x: f32, y: f32) -> Intent {
        if self.view != View::Agents || self.hit_at(x, y).is_some() || !self.list_rect.contains(x, y) {
            return Intent::None;
        }
        match self.list.middle_press(x, y) {
            smart::Intent::None => Intent::None,
            i => Intent::Smart(i),
        }
    }

    /// Pointer move: returns whether a redraw is needed and the cursor icon.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let mut changed = hit != self.hover;
        self.hover = hit;
        // Disarm the trash confirmation as soon as the pointer leaves it.
        if hit != Some(Hit::EmptyArchive) && std::mem::take(&mut self.armed) {
            changed = true;
        }
        let mut icon = match hit {
            Some(Hit::Search) => CursorIcon::Text,
            Some(Hit::Top | Hit::AccountDetail | Hit::Account(_)) | None => CursorIcon::Default,
            Some(_) => CursorIcon::Pointer,
        };
        let in_list = hit.is_none() && self.list_rect.contains(x, y);
        if in_list && self.view == View::Archived {
            let (c, i) = self.archived.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else if in_list && self.view == View::Files {
            let (c, i) = self.tree.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else if in_list {
            let (c, i) = self.list.mouse_move(x, y);
            changed |= c;
            icon = i;
        } else {
            changed |= self.list.leave() | self.archived.leave() | self.tree.leave();
        }
        (changed, icon)
    }

    pub fn leave(&mut self) -> bool {
        self.hover.take().is_some()
            | self.list.leave()
            | self.archived.leave()
            | self.tree.leave()
            | std::mem::take(&mut self.armed)
            | std::mem::take(&mut self.edge_hover)
    }

    // ───────────────────────── Width ─────────────────────────

    /// Grabs the resize edge at `edge` with the pointer at `x`.
    pub fn start_resize(&mut self, x: f32, edge: f32) {
        self.leave();
        self.account = None;
        self.resize = Some(Resize { grab: x - edge, live: edge });
    }

    /// Moves the grabbed edge with the pointer (`x`) up to `room` (max available space), and also
    /// below the minimum so inner content fades out. Returns `true` if width changed.
    pub fn drag_resize(&mut self, x: f32, scale: f32, room: f32) -> bool {
        let Some(r) = self.resize.as_mut() else { return false };
        let live = (x - r.grab).min((MAX_W * scale).min(room)).max(1.0).round();
        std::mem::replace(&mut r.live, live) != live
    }

    /// Releases the edge. Returns `true` if inner content had completely faded out, meaning the
    /// sidebar should collapse (reopening restores the prior width). Otherwise saves the new width,
    /// clamped to at least the minimum.
    pub fn end_resize(&mut self, scale: f32) -> bool {
        let Some(r) = self.resize.take() else { return false };
        if presence(r.live, scale) == 0.0 {
            return true;
        }
        self.chosen = Some((r.live / scale).max(MIN_W));
        false
    }

    /// Scroll wheel or gesture at (`x`, `y`): scrolls the account strip horizontally when over it,
    /// otherwise scrolls the list. Returns `true` if anything moved.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        if let Some(moved) = self.strip.wheel(x, y, dx, dy) {
            return moved;
        }
        match self.view {
            View::Agents => self.list.wheel(dy),
            View::Archived => self.archived.wheel(dy),
            View::Files => self.tree.wheel(dy),
        }
    }

    // ───────────────────────── Drawing ─────────────────────────

    /// Draws the sidebar in `rect` (from the top of the window). `inset`: right edge of the window
    /// buttons. `data`: all agents; rows filtered out fade out (and back in). `archived`: archived
    /// conversations.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ctx: &mut Ctx,
        rect: Rect,
        inset: f32,
        data: &smart::Data,
        archived: &[Entry],
        accounts: &[Account],
        win_w: f32,
    ) {
        self.hits.clear();
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        // Matches the window chrome background (pure black in dark theme) with no divider.
        let bg = Color([theme.chrome.0[0], theme.chrome.0[1], theme.chrome.0[2], 1.0]);
        ctx.rect(L_TERM, rect, bg);
        // The resize edge starts where it can be grabbed, below the fixed window controls.
        let bar_h = crate::draw::bar_height(ctx.fonts, s);
        let grip = match (self.resize.is_some(), self.edge_hover) {
            (true, _) => Some(crate::draw::Grip::Drag),
            (_, true) => Some(crate::draw::Grip::Hover),
            _ => None,
        };
        if let Some(grip) = grip.filter(|_| rect.h > bar_h) {
            let edge = Rect::new(rect.x + rect.w - line, rect.y + bar_h, line, rect.h - bar_h);
            crate::draw::draw_grip(ctx, edge, grip);
        }
        if self.view == View::Archived && archived.is_empty() {
            self.armed = false;
        }

        // Top: window traffic lights (placed by macOS) and the collapse toggle.
        self.hits.push((Rect::new(rect.x, rect.y, rect.w - line, bar_h), Hit::Top));
        let tr = toggle_rect(ctx.fonts, s, inset);
        draw_toggle(ctx, tr, true, self.hover == Some(Hit::Toggle), None);
        self.hits.push((tr, Hit::Toggle));

        // When dragging below the minimum width, inner content does not squish: it stays at minimum
        // width, slides off to the left behind the edge, and fades out. Once fully faded, releasing
        // collapses it. The collapse button neither moves nor fades: it stays behind.
        let (full, alpha) = content_layout(rect.w, s, self.sliding.filter(|_| self.resize.is_none()));
        let rect = Rect::new(rect.x + rect.w - full, rect.y, full, rect.h);
        let inside = ctx.frame.mark();

        // Header (`header`): new session and project buttons, search box, and filters.
        let top = self.draw_header(ctx, rect, bar_h + ch * 0.35, data, archived.len(), bg);
        // Footer (and account strip) metrics.
        let pad = (cw * 1.0).round();
        let hh = (ch * 1.7).round();

        // List between header and footer. Footer and account strip share the same height.
        let fh = (ch * 2.2).round();
        let foot = Rect::new(rect.x, (rect.y + rect.h - fh).max(top), rect.w - line, fh);
        let row_h = if accounts.is_empty() || foot.y - top < 2.0 * fh { 0.0 } else { fh };
        let account_row = Rect::new(foot.x, foot.y - row_h, foot.w, row_h);
        let body = Rect::new(rect.x, top, rect.w - line, (account_row.y - top).max(0.0));
        self.list_rect = body;
        match self.view {
            View::Agents => {
                let vis = self.track(data.agents, data.now);
                self.list.draw_list(ctx, body, self.focused && !self.searching, data, bg, &vis);
                // Agents exist, but none match the filter or search: show notice, cross-fading
                // with rows leaving or returning.
                self.empty.toward(!vis.iter().any(|v| v.live), data.now);
                let alpha = Vis { amount: self.empty.amount(data.now), live: false }.alpha();
                if !data.agents.is_empty() && alpha > 0.0 {
                    let drawn = ctx.frame.mark();
                    smart::center_text(ctx, body, t(S::SideNoMatches), None);
                    ctx.frame.fade_since(drawn, alpha);
                }
                self.moving = self.unsettled(data.now);
            },
            View::Archived => {
                self.moving = false;
                let now = crate::restore::now_secs();
                self.archived.draw(ctx, body, self.focused && !self.searching, archived, &self.query, now);
            },
            View::Files => {
                self.moving = false;
                let focused = self.focused && !self.searching;
                self.tree.draw(ctx, body, focused, &self.query, self.open_file.as_deref());
            },
        }

        // Bottom bar, masking list overflow: buttons for the other views (files and archived, with
        // count), highlighted when active and aligned with the search box.
        ctx.rect(L_PANE_UI, foot, bg);
        ctx.frame.rect(L_PANE_UI, foot.x, foot.y, foot.w, line, theme.border);
        let fb = Rect::new(rect.x + pad, foot.y + ((fh - hh) / 2.0).round(), foot.w - 2.0 * pad, hh);
        let gap = (cw * 0.5).round();
        let half = ((fb.w - gap) / 2.0).floor();
        let files_b = Rect::new(fb.x, fb.y, half, hh);
        let archive_b = Rect::new(fb.x + half + gap, fb.y, fb.x + fb.w - (fb.x + half + gap), hh);
        let count = if archived.is_empty() { String::new() } else { archived.len().to_string() };
        self.foot_button(ctx, files_b, Icon::Folder, t(S::SideFiles), "", Hit::Files, View::Files);
        self.foot_button(ctx, archive_b, Icon::Archive, t(S::SideArchived), &count, Hit::Archive, View::Archived);
        if row_h > 0.0 {
            let open: Vec<Agent> = data.agents.iter().filter_map(|a| a.status.agent).collect();
            self.draw_accounts(ctx, account_row, pad, hh, accounts, &open, bg);
        } else {
            self.account = None;
            self.strip = Default::default();
        }
        ctx.frame.fade_since(inside, alpha);
        self.tree.draw_drag(ctx, bg);
        if self.resize.is_some() || self.tree.dragging() {
            return;
        }

        // Button tooltips.
        let tip = match self.hover {
            Some(Hit::Toggle) => Some((tr, t(S::SideHide), "⇧⌘A")),
            // Label is hidden when too narrow: show it on hover instead.
            Some(Hit::NewProject) => {
                self.rect_of(Hit::NewProject).filter(|r| r.w < r.h * 1.5).map(|r| (r, t(S::SideNewProject), ""))
            },
            Some(Hit::EmptyArchive) => {
                let label = if self.armed { S::SideEmptyConfirm } else { S::SideEmptyArchive };
                self.rect_of(Hit::EmptyArchive).map(|r| (r, t(label), ""))
            },
            // Above the bottom buttons: below would clip outside the window (`draw_tooltip` places
            // it 6 pt beneath the given rect).
            Some(Hit::Archive | Hit::Files) => {
                let (b, view, show, keys) = if self.hover == Some(Hit::Files) {
                    (files_b, View::Files, S::SideShowFiles, "⇧⌘E")
                } else {
                    (archive_b, View::Archived, S::SideShowArchived, "")
                };
                let (label, keys) = if self.view == view { (S::SideBackToAgents, "esc") } else { (show, keys) };
                let above = (b.y - smart::tooltip_height(ctx.fonts) - 12.0 * s).round();
                Some((Rect::new(b.x, above, b.w, 0.0), t(label), keys))
            },
            Some(Hit::FoldAll) => self.rect_of(Hit::FoldAll).map(|r| (r, t(S::SideFoldAll), "")),
            None => match self.view {
                View::Agents => self.list.button_tip(),
                View::Archived => self.archived.tip(),
                View::Files => None,
            }
            .map(|(r, label)| (r, label, "")),
            _ => None,
        };
        if let Some((r, label, keys)) = tip {
            smart::draw_tooltip(ctx, r, label, keys, win_w);
        }
    }

    fn rect_of(&self, hit: Hit) -> Option<Rect> {
        self.hits.iter().find(|(_, h)| *h == hit).map(|(r, _)| *r)
    }

    /// Bottom bar button: icon, label, and optional count on the right. Highlighted while its view
    /// is active.
    #[allow(clippy::too_many_arguments)]
    fn foot_button(&mut self, ctx: &mut Ctx, b: Rect, icon: Icon, label: &str, count: &str, hit: Hit, view: View) {
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let on = self.view == view;
        let over = self.hover == Some(hit);
        if on || over {
            ctx.rounded(L_PANE_UI, b, (6.0 * s).round(), theme.fg.alpha(if on { 0.08 } else { 0.05 }));
        }
        let foot_font = font::UI | font::SMALL;
        let small = ctx.fonts.cell(foot_font);
        let ipx = (small.h * 0.85).round();
        let fix = b.x + (cw * 0.5).round();
        if let Some(g) = ctx.renderer.icon(icon, ipx as u32) {
            let c = if on {
                theme.accent
            } else if over {
                theme.fg
            } else {
                theme.muted
            };
            ctx.frame.glyph(L_PANE_UI, &g, fix, (b.y + (b.h - ipx) / 2.0).round(), c);
        }
        let count_w = ctx.text_width_in(count, foot_font);
        let count_x = (b.x + b.w - (cw * 0.8).round() - count_w).round();
        let ltx = fix + ipx + (cw * 0.7).round();
        let fty = (b.y + (b.h - small.h) / 2.0).round();
        let end = if count.is_empty() { b.x + b.w - (cw * 0.5).round() } else { count_x - cw };
        let label = ctx.fit(label, end - ltx, foot_font);
        ctx.text(L_PANE_UI, ltx, fty, &label, if on || over { theme.fg } else { theme.muted }, foot_font);
        if !count.is_empty() {
            ctx.text(L_PANE_UI, count_x, fty, count, theme.muted, foot_font);
        }
        self.hits.push((b, hit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_a_narrow_sidebar_preserves_its_fade() {
        let scale = 2.0;
        let min = MIN_W * scale;
        let close = CLOSE_W * scale;
        // Closing never brings back content that was already faded out on release.
        for w in [close, close / 2.0, 1.0] {
            assert_eq!(content_layout(w, scale, Some(close)), (min, 0.0));
        }
        // Snapping back to minimum starts from the same position and opacity.
        let half = (min + close) / 2.0;
        assert_eq!(content_layout(half, scale, None), content_layout(half, scale, Some(min)));
        assert_eq!(content_layout(half, scale, Some(min)), (min, 0.25));
        assert_eq!(content_layout(min, scale, Some(min)), (min, 1.0));
    }

    #[test]
    fn dragging_the_edge_closes_it_only_once_faded() {
        let s = 2.0;
        let mut bar = Sidebar::new();
        // Between minimum and collapse threshold: content half-faded; releasing snaps to minimum.
        bar.start_resize(600.0, 600.0);
        assert!(bar.drag_resize(330.0, s, 2000.0));
        assert!((presence(330.0, s) - 0.5).abs() < 1e-6);
        assert!(!bar.end_resize(s));
        assert_eq!(bar.chosen, Some(MIN_W));
        // Fully faded: collapses and keeps the previous width.
        bar.start_resize(600.0, 600.0);
        bar.drag_resize(2.0 * CLOSE_W, s, 2000.0);
        assert!(bar.end_resize(s));
        assert_eq!(bar.chosen, Some(MIN_W));
        // Dragging wider, clamped to available space (width stored in points).
        bar.start_resize(605.0, 600.0);
        bar.drag_resize(5000.0, s, 900.0);
        assert_eq!(bar.resize.map(|r| r.live), Some(900.0));
        assert!(!bar.end_resize(s));
        assert_eq!(bar.chosen, Some(450.0));
    }
}
