//! Multiple windows in the same process. The current window (the one whose event is being
//! handled) holds its state in `App`'s fields, so the rest of the code doesn't know there are
//! more; the others store theirs in a `Win` and are swapped in when an event arrives for them.

use super::*;
use winit::dpi::LogicalPosition;

pub(super) use super::native::{
    center_window_buttons, keep_window_still, mouse_in_window, set_window_animation, show_window, titlebar_double_click,
};

macro_rules! per_window {
    ($($field:ident: $ty:ty = $init:expr,)*) => {
        /// Per-window state (panes, config, and theme are shared across all windows).
        pub(super) struct Win {
            $($field: $ty,)*
        }

        impl Win {
            fn new() -> Win {
                Win { $($field: $init,)* }
            }
        }

        impl App {
            /// Swaps the current window's state with `w`.
            fn exchange(&mut self, w: &mut Win) {
                $(std::mem::swap(&mut self.$field, &mut w.$field);)*
            }
        }
    };
}

per_window! {
    gfx: Option<Gfx> = None,
    tabs: Vec<Tab> = Vec::new(),
    active: usize = 0,
    mouse: Mouse = Mouse::default(),
    focused: bool = true,
    search: Option<Search> = None,
    palette: Option<Palette> = None,
    confirm: Option<ConfirmDialog> = None,
    context_menu: Option<crate::contextmenu::ContextMenu> = None,
    input_dialog: Option<crate::promptinput::InputDialog> = None,
    project_search: Option<crate::projectsearch::ProjectSearch> = None,
    palette_scroll: usize = 0,
    palette_hover: Option<usize> = None,
    history: Option<HistoryMenu> = None,
    history_drawn: Option<history::Drawn> = None,
    history_hover: Option<usize> = None,
    history_wheel: f64 = 0.0,
    prefs: Option<Prefs> = None,
    prefs_wheel: f64 = 0.0,
    stats: Option<crate::stats::StatsView> = None,
    preedit: Option<String> = None,
    hovered_block: Option<(usize, u64)> = None,
    hovered_link: Option<(usize, LinkHit)> = None,
    hovered_divider: Option<usize> = None,
    toast: Option<(String, Instant, Instant)> = None,
    keycast: crate::keycast::Keycast = Default::default(),
    keycast_drawn: Option<u64> = None,
    zoom: f32 = 0.0,
    layout: Layout = Layout::default(),
    last_ime: Option<(i32, i32)> = None,
    last_title: String = String::new(),
    occluded: bool = false,
    marquees: Vec<draw::Marquee> = Vec::new(),
    space_marquees: Vec<draw::Marquee> = Vec::new(),
    space_motion: crate::tabmotion::TabMotion = Default::default(),
    marquee_wake: Option<Instant> = None,
    blink_epoch: Instant = Instant::now(),
    blink_at: Option<Caret> = None,
    blink_drawn: bool = false,
    fade_drawn: Option<u64> = None,
    scrollbar_drawn: Option<u64> = None,
    diff: Option<crate::diffview::DiffView> = None,
    file_panel: Option<crate::diffview::DiffView> = None,
    peek: crate::peek::Peeker = Default::default(),
    stamp: u64 = 0,
    smart_tick: Option<Instant> = None,
    flash: Option<(usize, Instant)> = None,
    layout_anim: Option<motion::LayoutAnim> = None,
    space_anim: Option<motion::SpaceAnim> = None,
    side_anim: Option<motion::SideAnim> = None,
    home_leaving: Option<(usize, crate::home::Home, Instant, bool)> = None,
    hovers: crate::anim::Hover<HoverKey> = Default::default(),
    layout_anim_pending: bool = false,
    float_drag: Option<floatglue::FloatDrag> = None,
    float_hover: Option<(usize, floatglue::FloatHit)> = None,
    sidebar: crate::sidebar::Sidebar = crate::sidebar::Sidebar::new(),
}

impl Win {
    pub(super) fn has_stats(&self) -> bool {
        self.stats.is_some()
    }

    fn diff_covers(&self) -> bool {
        self.file_panel.as_ref().or(self.diff.as_ref()).is_some_and(|d| d.covers) || self.stats.is_some()
    }
}

/// External view of a window (for things that aggregate all of them: the agents panel, ports…).
pub(super) struct WinView<'a> {
    /// Whether this is the current window (stored in `App`'s fields).
    pub(super) current: bool,
    pub(super) tabs: &'a [Tab],
    pub(super) active: usize,
    pub(super) focused: bool,
    pub(super) occluded: bool,
    pub(super) diff_covers: bool,
}

/// Window to open: either with a new tab in `cwd` or with an existing tab.
pub(super) struct NewWindow {
    pub(super) cwd: Option<PathBuf>,
    pub(super) tab: Option<Tab>,
    /// Top-left corner and content size, in screen points.
    pub(super) pos: Option<LogicalPosition<f64>>,
    pub(super) size: Option<LogicalSize<f64>>,
    pub(super) zoom: f32,
}

/// Testing (`MIDTERM_BACKGROUND=1`): windows open without stealing focus from the currently
/// active app.
pub fn background() -> bool {
    std::env::var_os("MIDTERM_BACKGROUND").is_some()
}

impl App {
    /// Repositions the current window's traffic-light buttons (see `center_window_buttons`).
    pub(super) fn center_window_buttons(&self) {
        if let Some(g) = &self.gfx {
            center_window_buttons(&g.window, draw::bar_height(&g.fonts, g.scale) / g.scale);
        }
    }

    /// Brings the current window to the front with focus.
    pub(super) fn focus_window(&self) {
        if let Some(g) = self.gfx.as_ref().filter(|_| !background()) {
            g.window.focus_window();
        }
    }

    /// All windows, current one first.
    pub(super) fn windows(&self) -> impl Iterator<Item = WinView<'_>> {
        let current = WinView {
            current: true,
            tabs: &self.tabs,
            active: self.active,
            focused: self.focused,
            occluded: self.occluded,
            diff_covers: self.diff_covers(),
        };
        std::iter::once(current).chain(self.others.iter().filter(|w| w.gfx.is_some()).map(|w| WinView {
            current: false,
            tabs: &w.tabs,
            active: w.active,
            focused: w.focused,
            occluded: w.occluded,
            diff_covers: w.diff_covers(),
        }))
    }

    pub(super) fn cur_id(&self) -> Option<WindowId> {
        self.gfx.as_ref().map(|g| g.window.id())
    }

    /// All windows, current one first.
    pub(super) fn window_ids(&self) -> Vec<WindowId> {
        let others = self.others.iter().filter_map(|w| w.gfx.as_ref().map(|g| g.window.id()));
        self.cur_id().into_iter().chain(others).collect()
    }

    /// Makes window `id` the current one. Returns false if it does not exist.
    pub(super) fn switch_to(&mut self, id: WindowId) -> bool {
        if self.cur_id() == Some(id) {
            return true;
        }
        let Some(i) = self.others.iter().position(|w| w.gfx.as_ref().is_some_and(|g| g.window.id() == id)) else {
            return false;
        };
        let mut w = self.others.swap_remove(i);
        self.exchange(&mut w);
        if w.gfx.is_some() {
            self.others.push(w);
        }
        true
    }

    /// Makes the window containing the pane the current one. Returns false if not in any.
    pub(super) fn switch_to_pane(&mut self, pid: usize) -> bool {
        if self.tabs.iter().any(|t| t.root.contains(pid)) {
            return true;
        }
        let id = self
            .others
            .iter()
            .find(|w| w.tabs.iter().any(|t| t.root.contains(pid)))
            .and_then(|w| w.gfx.as_ref().map(|g| g.window.id()));
        id.is_some_and(|id| self.switch_to(id))
    }

    /// Makes the window whose diff panel awaits load `gen` (or its apply) the current one.
    pub(super) fn switch_to_diff(&mut self, gen: u64) -> bool {
        let waits = |d: &crate::diffview::DiffView| d.gen == gen || d.applying == Some(gen);
        if [&self.diff, &self.file_panel].into_iter().flatten().any(waits) {
            return true;
        }
        let id = self
            .others
            .iter()
            .find(|w| [&w.diff, &w.file_panel].into_iter().flatten().any(waits))
            .and_then(|w| w.gfx.as_ref().map(|g| g.window.id()));
        id.is_some_and(|id| self.switch_to(id))
    }

    /// Makes the window whose project search is waiting for `id` the current one.
    pub(super) fn switch_to_project_search(&mut self, id: u64) -> bool {
        let waits = |s: &Option<crate::projectsearch::ProjectSearch>| s.as_ref().is_some_and(|s| s.awaits(id));
        if waits(&self.project_search) {
            return true;
        }
        let window = self.others.iter().find(|w| waits(&w.project_search));
        let window = window.and_then(|w| w.gfx.as_ref().map(|g| g.window.id()));
        window.is_some_and(|window| self.switch_to(window))
    }

    /// Makes the window whose file tree awaits this job the current one. Returns false if none.
    pub(super) fn switch_to_files(&mut self, gen: u64) -> bool {
        if self.sidebar.files_expects(gen) {
            return true;
        }
        let id = self
            .others
            .iter()
            .find(|w| w.sidebar.files_expects(gen))
            .and_then(|w| w.gfx.as_ref().map(|g| g.window.id()));
        id.is_some_and(|id| self.switch_to(id))
    }

    /// Makes the window awaiting this preview the current one (if it is not already).
    pub(super) fn switch_to_peek(&mut self, l: &crate::peek::Loaded) {
        if self.peek.expects(l) {
            return;
        }
        let id = self.others.iter().find(|w| w.peek.expects(l)).and_then(|w| w.gfx.as_ref().map(|g| g.window.id()));
        if let Some(id) = id {
            self.switch_to(id);
        }
    }

    /// Makes the focused or most recent window the current one (for menu bar actions).
    pub(super) fn switch_to_front(&mut self) {
        if self.focused {
            return;
        }
        let cur_key = (self.focused, self.stamp);
        let front = self
            .others
            .iter()
            .filter_map(|w| w.gfx.as_ref().map(|g| ((w.focused, w.stamp), g.window.id())))
            .max_by_key(|(k, _)| *k);
        if let Some((k, id)) = front {
            if k > cur_key {
                self.switch_to(id);
            }
        }
    }

    pub(super) fn redraw_all(&self) {
        self.redraw();
        for g in self.others.iter().filter_map(|w| w.gfx.as_ref()) {
            g.request_redraw();
        }
    }

    /// Redraws the window where the pane is visible, if it is visible in any.
    pub(super) fn redraw_pane(&self, pid: usize) {
        if self.pane_visible(pid) {
            self.redraw();
            return;
        }
        let shows = |w: &&Win| w.tabs.get(w.active).is_some_and(|t| t.root.contains(pid));
        if let Some(g) = self.others.iter().find(shows).and_then(|w| w.gfx.as_ref()) {
            g.request_redraw();
        }
    }

    /// Order in which windows have been activated: the most recent one is on top.
    pub(super) fn next_stamp(&mut self) -> u64 {
        self.stamp_seq += 1;
        self.stamp_seq
    }

    /// Position and content size of the current window on screen, in points.
    pub(super) fn screen_frame(&self) -> Option<(LogicalPosition<f64>, LogicalSize<f64>)> {
        let g = self.gfx.as_ref()?;
        let s = g.window.scale_factor();
        let pos = g.window.inner_position().ok()?.to_logical(s);
        Some((pos, g.window.inner_size().to_logical(s)))
    }

    /// Opens a window without tabs and makes it current. On failure, notifies in the previous
    /// window (which remains current) and returns false.
    pub(super) fn open_bare_window(
        &mut self,
        el: &ActiveEventLoop,
        pos: Option<LogicalPosition<f64>>,
        size: Option<LogicalSize<f64>>,
        zoom: f32,
    ) -> bool {
        let mut prev = Win::new();
        prev.zoom = zoom;
        self.exchange(&mut prev);
        match self.init_gfx(el, size, pos) {
            Ok(g) => self.gfx = Some(g),
            Err(e) => {
                self.exchange(&mut prev);
                self.toast(e);
                return false;
            },
        }
        if prev.gfx.is_some() {
            self.others.push(prev);
        }
        self.stamp = self.next_stamp();
        self.apply_window_opacity();
        true
    }

    /// Opens a window and makes it current. Returns false on failure (any transferred tab returns
    /// to the previous window).
    pub(super) fn open_window(&mut self, el: &ActiveEventLoop, req: NewWindow) -> bool {
        if !self.open_bare_window(el, req.pos, req.size, req.zoom) {
            if let Some(tab) = req.tab {
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
                self.structure_changed();
            }
            return false;
        }
        match req.tab {
            Some(tab) => {
                self.tabs.push(tab);
                self.active = 0;
                self.structure_changed();
            },
            None if homeglue::at_start(self.cfg.start_screen) => self.new_home_tab(req.cwd),
            None => self.new_tab(req.cwd),
        }
        true
    }

    /// Top-left corner for a new window: slightly below and to the right of the current one.
    pub(super) fn cascade(&self) -> Option<LogicalPosition<f64>> {
        let g = self.gfx.as_ref()?;
        let p = g.window.outer_position().ok()?.to_logical::<f64>(g.window.scale_factor());
        Some(LogicalPosition::new(p.x + 24.0, p.y + 24.0))
    }

    /// Closes the current window and its shells (dropped in `reap_windows`). Running agents are
    /// archived beforehand (see `archive_on_close`).
    pub(super) fn close_window(&mut self) {
        if let Err(message) = self.save_window_edits() {
            self.toast(message);
            return;
        }
        let mut ids = Vec::new();
        for tab in &self.tabs {
            tab.root.panes(&mut ids);
        }
        self.archive_on_close(&ids);
        self.tabs.clear();
        for id in ids {
            self.panes.remove(&id);
            self.smart.remove(&id);
            self.webs.remove(&id);
            self.web_pip_close_owner(id);
        }
        #[cfg(target_os = "macos")]
        self.sync_dock_badge();
        self.search = None;
        self.history = None;
        self.peek.clear();
    }

    /// Palette: moves the focused floating card into a new window (if there are two or more).
    pub(super) fn tab_to_new_window(&mut self) {
        let Some(focused) = self.focused_id() else { return };
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let mut ids = Vec::new();
        tab.root.panes(&mut ids);
        if ids.len() < 2 {
            return;
        }
        let root = std::mem::replace(&mut tab.root, Node::leaf(usize::MAX).into());
        let Some(next_root) = root.remove(focused) else { return };
        tab.root = next_root;
        let mut rem = Vec::new();
        tab.root.panes(&mut rem);
        if let Some(&last) = rem.iter().rev().find(|id| !tab.root.is_folded(**id)).or(rem.last()) {
            tab.focused = last;
        }
        let (pos, size, zoom) = (self.cascade(), self.screen_frame().map(|f| f.1), self.zoom);
        self.structure_changed();
        let moved = Tab::new(Node::leaf(focused).into(), focused, None);
        self.new_windows.push(NewWindow { cwd: None, tab: Some(moved), pos, size, zoom });
    }

    /// Drops windows that have no panes left. Exits when none remain.
    pub(super) fn reap_windows(&mut self) {
        // Also reached when the last shell exits on its own. If there is a
        // conflict, keep the window and editor open until resolved.
        if self.tabs.is_empty() || self.others.iter().any(|w| w.tabs.is_empty()) {
            let current = self.cur_id();
            for id in self.window_ids() {
                self.switch_to(id);
                if self.tabs.is_empty() {
                    if let Err(message) = self.save_window_edits() {
                        self.new_home_tab(None);
                        self.toast(message);
                    }
                }
            }
            if let Some(id) = current {
                self.switch_to(id);
            }
        }
        self.others.retain(|w| !w.tabs.is_empty());
        if self.gfx.is_some() && self.tabs.is_empty() {
            let next = self.others.iter().enumerate().max_by_key(|(_, w)| w.stamp).map(|(i, _)| i);
            match next {
                Some(i) => {
                    let mut w = self.others.swap_remove(i);
                    self.exchange(&mut w);
                    drop(w);
                    self.focus_window();
                },
                None => self.exit = true,
            }
        }
    }
}
