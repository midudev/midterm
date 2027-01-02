//! Agent usage page integration in App (view and data in `crate::stats`): opening and closing,
//! loading logs on a background thread, and routing keyboard, mouse, and scroll input.
//!
//! Per-window overlay covering the content area (the sidebar and tabs remain visible). Switching
//! tabs or focusing another pane (an agent from the sidebar, ⌘T…) dismisses it. Loaded data is
//! shared across windows.

use super::*;
use std::sync::Arc;

use crate::stats::{Intent as StatsIntent, Progress, StatsView};

/// Repaint interval while logs are loading (to update the file count).
const LOADING_FRAME: Duration = Duration::from_millis(120);

impl App {
    /// ⇧⌘U: open the stats page, or close it if already open.
    pub(super) fn toggle_stats(&mut self) {
        if self.stats.take().is_some() {
            self.stats_closed();
            return;
        }
        self.palette = None;
        self.sidebar.blur();
        self.peek.clear();
        self.hovered_block = None;
        self.hovered_link = None;
        self.mouse.folded = None;
        let mut view = StatsView::new();
        view.anchor = (self.active, self.focused_id());
        if let Some((gen, data)) = &self.stats_data {
            view.sync(*gen, data);
        }
        self.stats = Some(view);
        // Always reload: unchanged entries come straight from cache.
        self.stats_reload();
        self.set_cursor_icon(CursorIcon::Default);
        self.redraw();
    }

    fn stats_closed(&mut self) {
        // Loaded data uses memory: drop it (any other open stats window holds its own Arc clone).
        self.stats_data = None;
        self.set_cursor_icon(CursorIcon::Default);
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        self.redraw();
    }

    fn stats_reload(&mut self) {
        if self.stats_progress.is_some() {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.stats_progress = Some(progress.clone());
        crate::stats::spawn_load(self.proxy.clone(), progress);
    }

    pub(super) fn stats_loaded(&mut self, data: crate::stats::Data) {
        self.stats_progress = None;
        self.sidebar_usage = crate::stats::WeekUsage::from_tasks(&data.tasks, data.at);
        self.sidebar_usage_due = Some(Instant::now() + Duration::from_secs(300));
        self.refresh_home_projects();
        let gen = self.stats_data.as_ref().map_or(1, |d| d.0 + 1);
        let data = Arc::new(data);
        let mut any_open = false;
        if let Some(view) = self.stats.as_mut() {
            view.sync(gen, &data);
            any_open = true;
        }
        any_open |= self.others.iter().any(|w| w.has_stats());
        // If the user closed Stats before loading finished, don't keep `Data` in memory.
        if any_open {
            self.stats_data = Some((gen, data));
        }
        self.redraw_all();
    }

    /// Bounding rect for the stats page: full content area below the tab bar and right of the sidebar.
    fn stats_rect(&self) -> Option<Rect> {
        let g = self.gfx.as_ref()?;
        let size = g.window.inner_size();
        let (w, h) = (size.width as f32, size.height as f32);
        let x0 = self.sidebar_width();
        let top = self.layout.bar.as_ref().map_or(0.0, |b| b.height);
        Some(Rect::new(x0, top, (w - x0).max(1.0), (h - top).max(1.0)))
    }

    /// Before painting: dismiss if the active tab or focused pane changed, sync the latest data, and
    /// return the page rect.
    pub(super) fn stats_follow(&mut self) -> Option<Rect> {
        let anchor = (self.active, self.focused_id());
        if self.stats.as_ref().is_some_and(|s| s.anchor != anchor) {
            self.stats = None;
            self.stats_data = None;
            self.set_cursor_icon(CursorIcon::Default);
        }
        let view = self.stats.as_mut()?;
        if let Some((gen, data)) = &self.stats_data {
            view.sync(*gen, data);
        }
        self.stats_rect()
    }

    fn stats_intent(&mut self, intent: StatsIntent) {
        match intent {
            StatsIntent::None => {},
            StatsIntent::Redraw => self.redraw(),
            StatsIntent::Close => {
                self.stats = None;
                self.stats_closed();
            },
            StatsIntent::Reload => {
                self.stats_reload();
                self.redraw();
            },
            StatsIntent::OpenProject(dir) => {
                self.stats = None;
                self.stats_data = None;
                self.set_cursor_icon(CursorIcon::Default);
                self.new_tab(Some(dir));
                self.redraw();
            },
        }
    }

    /// Non-⌘ keys go to the stats page; with ⌘, only ⌘W (close) is handled so other shortcuts work.
    pub(super) fn stats_key(&mut self, ev: &KeyEvent) -> bool {
        if self.stats.is_none() || self.sidebar.focused {
            return false;
        }
        let mods = self.mods;
        if mods.super_key() {
            if !mods.shift_key() && ev.key_without_modifiers().as_ref() == Key::Character("w") {
                self.toggle_stats();
                return true;
            }
            return false;
        }
        if let Some(intent) = self.stats.as_mut().map(|s| s.key(ev, mods)) {
            self.stats_intent(intent);
        }
        true
    }

    fn stats_at(&self, x: f32, y: f32) -> bool {
        self.stats.is_some()
            && self.palette.is_none()
            && self.prefs.is_none()
            && self.stats_rect().is_some_and(|r| r.contains(x, y))
    }

    pub(super) fn stats_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if !self.stats_at(x, y) {
            return false;
        }
        if state == ElementState::Pressed && button == MouseButton::Left {
            if let Some(intent) = self.stats.as_mut().map(|s| s.press(x, y)) {
                self.stats_intent(intent);
            }
        }
        true
    }

    pub(super) fn stats_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if !self.stats_at(x, y) {
            if self.stats.as_mut().is_some_and(|s| s.leave()) {
                self.redraw();
            }
            return false;
        }
        let Some((redraw, icon)) = self.stats.as_mut().map(|s| s.mouse_move(x, y)) else { return false };
        self.set_cursor_icon(icon);
        if redraw {
            self.redraw();
        }
        true
    }

    pub(super) fn stats_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        if !self.stats_at(x, y) {
            return false;
        }
        if self.stats.as_mut().is_some_and(|s| s.wheel(delta)) {
            self.redraw();
        }
        true
    }

    /// Schedule periodic repaints while loading to update the file count.
    pub(super) fn stats_wake(&mut self) -> Option<Instant> {
        if self.stats_progress.is_none() || self.occluded {
            return None;
        }
        let now = Instant::now();
        let view = self.stats.as_mut()?;
        match view.tick {
            Some(t) if now < t => Some(t),
            _ => {
                let next = now + LOADING_FRAME;
                view.tick = Some(next);
                self.redraw();
                Some(next)
            },
        }
    }
}
