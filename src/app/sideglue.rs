//! Agent sidebar integration in App (view in `crate::sidebar`): layout in the window, toggle
//! button, and keyboard/mouse routing.

use super::*;
use crate::sidebar::{self, Intent as SideIntent};
use crate::smart;

impl App {
    /// Sidebar width in the current window (0 when collapsed). If widened past the default, it
    /// shrinks with the window down to the default; in an even narrower window it is hidden even
    /// when open so the terminal keeps enough room. While dragging its edge, returns the live width.
    pub(super) fn sidebar_width(&self) -> f32 {
        let Some(g) = self.gfx.as_ref().filter(|_| self.sidebar.open) else { return 0.0 };
        if let Some(r) = self.sidebar.resize {
            return r.live;
        }
        let want = sidebar::width(&g.fonts, g.scale, self.sidebar.chosen);
        let w = want.min(self.sidebar_room());
        if w < want.min(sidebar::width(&g.fonts, g.scale, None)) {
            return 0.0;
        }
        w
    }

    /// Maximum sidebar width that still leaves room for the terminal.
    fn sidebar_room(&self) -> f32 {
        self.gfx.as_ref().map_or(0.0, |g| (g.window.inner_size().width as f32 / 2.4).floor())
    }

    /// Right edge of the open sidebar if (`x`, `y`) is close enough to grab (below the tab strip,
    /// which handles tabs and window dragging).
    fn sidebar_edge_at(&self, x: f32, y: f32) -> Option<f32> {
        let g = self.gfx.as_ref()?;
        let side = self.sidebar_width();
        let tol = (4.0 * g.scale).round();
        let below_bar = y >= draw::bar_height(&g.fonts, g.scale);
        (side > 0.0 && below_bar && (x - side).abs() <= tol).then_some(side)
    }

    /// Release the sidebar resize edge if being dragged: if collapsed past the fade threshold, close
    /// it (like its toggle button); otherwise keep the new width. Returns true if a drag was active.
    pub(super) fn sidebar_release(&mut self) -> bool {
        // A held file-tree row: treat as a click or drop it where it was dragged.
        if self.sidebar.holding() {
            let inside = self.mouse.pos.0 < self.sidebar_width();
            let i = self.sidebar.release(inside);
            self.sidebar_intent(i);
            self.redraw();
            let (x, y) = self.mouse.pos;
            self.on_mouse_move(x, y);
            return true;
        }
        if self.sidebar.resize.is_none() {
            return false;
        }
        let scale = self.gfx.as_ref().map_or(1.0, |g| g.scale);
        // Below the minimum width, finish closing or snap back to the minimum from the release point.
        self.animate_sidebar(|app| {
            if app.sidebar.end_resize(scale) {
                app.sidebar.open = false;
                app.sidebar.blur();
            }
            app.sidebar.leave();
            app.relayout();
        });
        self.redraw();
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        true
    }

    /// Expand button when the sidebar is collapsed (when open, the sidebar draws it). On a clean
    /// start screen it only appears when the mouse approaches the top.
    pub(super) fn sidebar_toggle_rect(&self) -> Option<Rect> {
        let g = self.gfx.as_ref().filter(|_| self.sidebar_width() == 0.0 && self.show_top_tools())?;
        Some(sidebar::toggle_rect(&g.fonts, g.scale, self.bar_inset()))
    }

    pub(super) fn toggle_sidebar(&mut self) {
        // Open but no room (narrow window): the button shows it as collapsed; clicking cannot open it,
        // so mark it truly closed.
        let shown = self.sidebar_width() > 0.0;
        self.animate_sidebar(|app| {
            app.sidebar.open = !shown;
            if !app.sidebar.open {
                app.sidebar.blur();
                app.sidebar.leave();
            }
            app.sidebar.toggle_hover = false;
            app.relayout();
        });
        // Opening with the file tree visible: sync to the currently active pane.
        self.files_sync(true);
        self.redraw();
    }

    /// Tick sidebar usage refreshes, file-tree polling, and list filter animations; returns the next
    /// wake deadline.
    pub(super) fn sidebar_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.occluded || self.sidebar_width() == 0.0 {
            return None;
        }
        let refresh = self.account_usage.tick(&self.proxy, now);
        let usage = self.tick_sidebar_usage(now);
        let mut next = match (refresh, usage) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Periodically refresh visible files; poll slower when unfocused (but still visible on another
        // display). Focusing the window triggers an immediate refresh.
        let slow = if self.focused { Duration::ZERO } else { Duration::from_secs(9) };
        if let Some(due) = self.sidebar.files_due().map(|d| d + slow) {
            if now >= due {
                self.files_sync(false);
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        if self.sidebar.animating(now) {
            self.animate_after(Duration::from_millis(16));
        }
        next
    }

    pub(super) fn tick_sidebar_usage(&mut self, now: Instant) -> Option<Instant> {
        if self.sidebar_usage_loading || self.stats_progress.is_some() {
            return None;
        }
        if self.sidebar_usage_due.is_some_and(|t| now < t) {
            return self.sidebar_usage_due;
        }
        self.sidebar_usage_loading = true;
        crate::stats::spawn_load_week(self.proxy.clone());
        None
    }

    /// Navigating or searching in the sidebar takes keyboard focus away from the file editor.
    fn focus_sidebar(&mut self) {
        self.sidebar.focused = true;
        if let Some(view) = self.file_panel.as_mut() {
            view.focused = false;
        }
    }

    /// ⇧⌘F: focus the agent search box, expanding the sidebar if collapsed.
    pub(super) fn search_agents(&mut self) {
        if self.sidebar_width() == 0.0 {
            self.toggle_sidebar();
        }
        if self.sidebar_width() > 0.0 {
            self.focus_sidebar();
            self.sidebar.focus_search();
        }
        self.redraw();
    }

    /// ⇧⌘A: open and focus the sidebar; if open, focus it; if focused, collapse it.
    pub(super) fn sidebar_shortcut(&mut self) {
        if self.sidebar_width() == 0.0 {
            self.toggle_sidebar();
            if self.sidebar_width() > 0.0 {
                self.focus_sidebar();
            }
        } else if self.sidebar.focused {
            self.toggle_sidebar();
        } else {
            self.focus_sidebar();
        }
        self.redraw();
    }

    pub(super) fn sidebar_intent(&mut self, i: SideIntent) {
        match i {
            SideIntent::None => {},
            SideIntent::Redraw => self.redraw(),
            SideIntent::Toggle => self.toggle_sidebar(),
            SideIntent::NewSession => {
                self.sidebar.blur();
                self.new_home_tab(None);
            },
            SideIntent::NewProject => {
                self.sidebar.blur();
                self.pick_project();
                self.redraw();
            },
            SideIntent::DragWindow => self.titlebar_press(),
            SideIntent::Unfocus => {
                self.sidebar.blur();
                self.redraw();
            },
            SideIntent::ShowArchive => {
                self.archive.reload();
                self.redraw();
            },
            SideIntent::Restore(id) => self.restore_archived(id),
            SideIntent::Forget(id) => self.forget_archived(id),
            SideIntent::EmptyArchive => self.empty_archive(),
            SideIntent::FilesJob(job) => {
                self.spawn_files(job);
                self.redraw();
            },
            SideIntent::FilesSync => {
                self.files_sync(true);
                self.redraw();
            },
            SideIntent::OpenFile(path) => self.open_tree_file(path),
            SideIntent::RevealFile(path) => crate::peek::reveal(&path, false),
            SideIntent::DropFile(path) => self.drop_tree_file(path),
            SideIntent::Smart(si) => match si {
                smart::Intent::Go(pane) => {
                    self.sidebar.blur();
                    self.go_to_pane(pane);
                },
                // Send Esc, just like pressing it in the agent pane.
                smart::Intent::Interrupt(pane) => {
                    if let Some(p) = self.panes.get(&pane) {
                        p.write(vec![0x1b]);
                    }
                    self.redraw();
                },
                smart::Intent::Archive(pane) => self.archive_agent(pane),
                smart::Intent::NewIn(pane) => {
                    self.sidebar.blur();
                    self.new_home_tab(self.panes.get(&pane).and_then(|p| p.cwd()));
                },
                smart::Intent::Unfocus => {
                    self.sidebar.blur();
                    self.redraw();
                },
                _ => self.redraw(),
            },
        }
    }

    // ───────────────────────── Keyboard and mouse ─────────────────────────

    /// Non-⌘ keys while the sidebar is focused. Returns true if consumed.
    pub(super) fn sidebar_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.sidebar.focused || self.cmd_held() {
            return false;
        }
        if self.sidebar_width() == 0.0 {
            self.sidebar.blur();
            return false;
        }
        // ⌃⇥ still switches tabs, and ⌥⇥ switches windows.
        if (self.mods.control_key() || self.mods.alt_key()) && ev.logical_key == Key::Named(NamedKey::Tab) {
            return false;
        }
        let mods = self.mods;
        let i = self.sidebar.key(ev, mods);
        self.sidebar_intent(i);
        true
    }

    /// ⌘ shortcuts while the sidebar is focused (⌘⌫). Returns true if handled.
    pub(super) fn sidebar_cmd(&mut self, ev: &KeyEvent) -> bool {
        if !self.sidebar.focused || self.mods.alt_key() || self.mods.control_key() || self.mods.shift_key() {
            return false;
        }
        let Some(i) = self.sidebar.cmd_key(ev) else { return false };
        self.sidebar_intent(i);
        true
    }

    /// Text input (IME, paste) while the sidebar is focused goes to the search box. Returns true
    /// if consumed (never reaches the terminal while the sidebar has focus).
    pub(super) fn sidebar_text(&mut self, text: &str) -> bool {
        if !self.sidebar.focused {
            return false;
        }
        if let Some(i) = self.sidebar.type_text(&crate::input::one_line(text)) {
            self.sidebar_intent(i);
            self.redraw();
        }
        true
    }

    /// Mouse button handling: clicks on the sidebar or its toggle button, or blurs it if clicked
    /// outside. Returns true if handled.
    pub(super) fn sidebar_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let pressed = state == ElementState::Pressed;
        if self.sidebar_toggle_rect().is_some_and(|r| r.contains(x, y)) {
            if pressed && button == MouseButton::Left {
                self.toggle_sidebar();
            }
            return true;
        }
        // Recover from a border or row drag whose release event was missed.
        if pressed {
            self.sidebar.cancel_hold();
            self.sidebar_release();
        }
        if let Some(edge) = self.sidebar_edge_at(x, y).filter(|_| pressed && button == MouseButton::Left) {
            self.sidebar.start_resize(x, edge);
            self.set_cursor_icon(CursorIcon::ColResize);
            self.redraw();
            return true;
        }
        let side = self.sidebar_width();
        if x >= side || !pressed {
            if pressed && self.sidebar.focused {
                self.sidebar.blur();
                self.redraw();
            }
            return false;
        }
        let i = match button {
            MouseButton::Left => {
                let cmd = self.cmd_held();
                self.sidebar.press(x, y, cmd)
            },
            MouseButton::Middle => self.sidebar.middle_press(x, y),
            MouseButton::Right => {
                if let Some((path, is_dir)) = self.sidebar.tree_item_at(x, y) {
                    self.open_tree_context_menu(path, is_dir, x, y);
                }
                return true;
            },
            _ => return true,
        };
        if self.sidebar.focused {
            self.focus_sidebar();
        }
        self.sidebar_intent(i);
        self.redraw();
        true
    }

    /// Mouse hover over the sidebar or its toggle button. Returns true if handled.
    pub(super) fn sidebar_mouse_move(&mut self, x: f32, y: f32) -> bool {
        // Dragging the edge: resize live alongside the terminal and tabs behind it.
        if self.sidebar.resize.is_some() {
            let (scale, room) = (self.gfx.as_ref().map_or(1.0, |g| g.scale), self.sidebar_room());
            if self.sidebar.drag_resize(x, scale, room) {
                self.relayout();
                self.redraw();
            }
            self.set_cursor_icon(CursorIcon::ColResize);
            return true;
        }
        // Held file-tree row: may begin dragging, including outside the sidebar.
        if self.sidebar.holding() {
            let scale = self.gfx.as_ref().map_or(1.0, |g| g.scale);
            if self.sidebar.drag_move(x, y, scale) {
                self.redraw();
            }
            let icon = if self.sidebar.dragging() { CursorIcon::Grabbing } else { CursorIcon::Pointer };
            self.set_cursor_icon(icon);
            return true;
        }
        // An active selection or divider drag stays owned even when passing over the sidebar.
        if self.mouse.left_down && (self.mouse.selecting.is_some() || self.mouse.divider.is_some()) {
            return false;
        }
        if self.sidebar_edge_at(x, y).is_some() {
            if self.sidebar.leave() | !std::mem::replace(&mut self.sidebar.edge_hover, true) {
                self.redraw();
            }
            self.set_cursor_icon(CursorIcon::ColResize);
            return true;
        }
        if std::mem::take(&mut self.sidebar.edge_hover) {
            self.redraw();
        }
        let over_toggle = self.sidebar_toggle_rect().is_some_and(|r| r.contains(x, y));
        if over_toggle != self.sidebar.toggle_hover {
            self.sidebar.toggle_hover = over_toggle;
            self.redraw();
        }
        if over_toggle {
            self.set_cursor_icon(CursorIcon::Pointer);
            return true;
        }
        if x >= self.sidebar_width() {
            if self.sidebar.leave() {
                self.redraw();
            }
            return false;
        }
        let (changed, icon) = self.sidebar.mouse_move(x, y);
        self.set_cursor_icon(icon);
        if changed {
            self.redraw();
        }
        if self.hovered_divider.take().is_some() {
            self.redraw();
        }
        true
    }

    /// Scroll wheel over the sidebar. Returns true if handled.
    pub(super) fn sidebar_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        if x >= self.sidebar_width() {
            return false;
        }
        let ch = self.gfx.as_ref().map_or(16.0, |g| g.fonts.cell_h);
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(dx, dy) => (dx * 3.0 * ch, dy * 3.0 * ch),
            MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32),
        };
        if self.sidebar.wheel(x, y, dx, dy) {
            self.redraw();
        }
        true
    }
}
