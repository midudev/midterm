//! The diff panel inside the App: opening it, loading it in the background, and routing
//! keyboard and mouse input to it. Lives separately so `app.rs` only holds the hooks.

use super::*;
use crate::diff::DiffSet;
use crate::diffview::{DiffView, Intent};
use crate::gitrun::Op;

/// Unique counter per load across the lifetime of the app: a load from a closed panel is never
/// confused with one from a newly reopened panel.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(super) fn next_gen() -> u64 {
    GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Startup notice if the previous run left rescued copies (including after an abrupt close while saving).
pub(super) fn rescued_notice() -> Option<String> {
    let copies = crate::rescue::unseen();
    let names = copies.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy()).collect::<Vec<_>>();
    let dir = crate::diff::tilde(&crate::rescue::dir());
    (!names.is_empty()).then(|| i18n::tf(S::DiffRescued, &[&names.join(", "), &dir]))
}

impl App {
    pub(super) fn active_reader(&self) -> Option<&DiffView> {
        self.file_panel.as_ref().or(self.diff.as_ref())
    }

    pub(super) fn active_reader_mut(&mut self) -> Option<&mut DiffView> {
        self.file_panel.as_mut().or(self.diff.as_mut())
    }

    pub(super) fn open_source(&mut self, pane: usize, path: PathBuf, line: Option<usize>) {
        // Edits in the currently open file are saved before switching files.
        if !self.save_page() {
            return;
        }
        self.peek.clear();
        self.search = None;
        self.history = None;
        self.hovered_block = None;
        self.hovered_link = None;
        self.sidebar.blur();
        self.file_panel = Some(DiffView::for_source(pane, path, line));
        self.relayout();
        self.load_source();
    }

    pub(super) fn load_source(&mut self) {
        let Some(view) = self.file_panel.as_mut() else { return };
        if view.loading {
            return;
        }
        let Some(file) = view.file.as_ref() else { return };
        view.loading = true;
        let path = file.path.clone();
        let lang = file.lang;
        let gen = next_gen();
        view.gen = gen;
        let proxy = self.proxy.clone();
        if let Err(e) = std::thread::Builder::new().name("file-view".into()).spawn(move || {
            let result = crate::source::load(&path, lang);
            let _ = proxy.send_event(UserEvent::Source(gen, result));
        }) {
            view.source_loaded(Err(e.to_string()));
        }
        self.redraw();
    }

    fn reload_reader(&mut self) {
        if self.file_panel.is_some() {
            self.load_source();
        } else {
            self.reload_diff();
        }
    }

    pub(super) fn diff_focused(&self) -> bool {
        self.active_reader().is_some_and(|d| d.focused)
    }

    /// The panel (or the agent usage page) covers the entire content area: no need to draw the
    /// terminal.
    pub(super) fn diff_covers(&self) -> bool {
        self.active_reader().is_some_and(|d| d.covers) || self.stats.is_some()
    }

    /// Area for terminal panes inside `content` (excluding the docked panel).
    pub(super) fn diff_split(&self, content: Rect) -> Rect {
        match (self.active_reader(), &self.gfx) {
            (Some(d), Some(g)) => d.split(content, g.fonts.cell_w, draw::fold_width(&g.fonts, g.scale)).1,
            _ => content,
        }
    }

    /// Saves edits in the file viewer. Returns false (with a toast) if saving failed.
    pub(super) fn save_page(&mut self) -> bool {
        match self.file_panel.as_mut().map(DiffView::stop_edit) {
            Some(Err(msg)) => {
                self.toast(msg);
                self.redraw();
                false
            },
            Some(Ok(true)) => {
                self.redraw();
                true
            },
            _ => true,
        }
    }

    /// ⌘E: opens it; if already open, focuses it (unfolding it); if already focused, closes it.
    /// With the file viewer focused, maximizes or docks it back.
    pub(super) fn toggle_diff(&mut self) {
        if let Some(page) = self.file_panel.as_mut() {
            if page.focused && !page.folded {
                let i = page.toggle_maximized();
                self.diff_intent(i);
            } else {
                self.open_diff();
            }
            return;
        }
        match self.diff.as_mut() {
            Some(d) if d.focused => self.close_diff(),
            Some(d) => {
                let i = d.unfold();
                self.diff_intent(i);
            },
            None => self.open_diff(),
        }
    }

    /// `midterm --diff`: the window opens with the panel already visible (loading in parallel at startup).
    pub fn start_with_diff(&mut self) {
        let cwd = self.initial_cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(config::home_dir);
        let mut d = DiffView::new();
        let gen = next_gen();
        d.loading = true;
        d.gen = gen;
        d.cwd = Some(cwd.clone());
        self.diff = Some(d);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("diff".into()).spawn(move || {
            let set = crate::diff::load(gen, &cwd);
            let _ = proxy.send_event(UserEvent::Diff(Box::new(set)));
        });
    }

    pub(super) fn open_diff(&mut self) {
        if !self.save_page() {
            return;
        }
        if self.file_panel.take().is_some() {
            self.relayout();
        }
        match self.diff.as_mut() {
            Some(d) => {
                if d.unfold() == Intent::Relayout {
                    self.relayout();
                }
            },
            None => {
                self.diff = Some(DiffView::new());
                self.hovered_block = None;
                self.hovered_link = None;
                self.history = None;
                self.history_drawn = None;
                self.relayout();
            },
        }
        self.reload_diff();
        self.redraw();
    }

    pub(super) fn close_diff(&mut self) {
        // Manual edits are saved; if saving fails, the panel stays open with the warning.
        if let Some(Err(msg)) = self.active_reader_mut().map(DiffView::stop_edit) {
            self.toast(msg);
            return;
        }
        if self.file_panel.take().is_some() || self.diff.take().is_some() {
            self.relayout();
            self.set_cursor_icon(CursorIcon::Default);
            self.redraw();
        }
    }

    /// Re-fetches git changes on a background thread for the active pane's repository.
    pub(super) fn reload_diff(&mut self) {
        let cwd = self.focused_pane().and_then(|p| p.cwd());
        let Some(d) = self.diff.as_mut() else { return };
        let Some(cwd) = cwd.or_else(|| d.root()) else { return };
        if d.loading {
            d.pending = true;
            return;
        }
        d.loading = true;
        d.gen = next_gen();
        d.cwd = Some(cwd.clone());
        let gen = d.gen;
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("diff".into()).spawn(move || {
            let set = crate::diff::load(gen, &cwd);
            let _ = proxy.send_event(UserEvent::Diff(Box::new(set)));
        });
        if spawned.is_err() {
            d.loading = false;
        }
    }

    /// Switched to another terminal pane or tab: if it is in another directory, the panel follows
    /// it (along with the sidebar file tree).
    pub(super) fn diff_follow_focus(&mut self) {
        self.files_sync(false);
        let Some(d) = self.diff.as_ref() else { return };
        let cwd = self.focused_pane().and_then(|p| p.cwd());
        if cwd.is_some() && cwd != d.cwd {
            self.reload_diff();
        }
    }

    pub(super) fn diff_loaded(&mut self, set: DiffSet) {
        let Some(d) = self.diff.as_mut() else { return };
        if set.gen != d.gen {
            return;
        }
        d.loading = false;
        let notice = d.set_data(set);
        if std::mem::take(&mut d.pending) {
            self.reload_diff();
        }
        if let Some(msg) = notice {
            self.toast(msg);
        }
        self.redraw();
    }

    /// Stops manual editing (saving changes) when focus moves elsewhere. Returns false on failure.
    pub(super) fn diff_stop_edit(&mut self) -> bool {
        let Some(d) = self.active_reader_mut() else { return true };
        match d.finish_edit() {
            Intent::Toast(msg) => {
                self.toast(msg);
                false
            },
            i => {
                self.diff_intent(i);
                true
            },
        }
    }

    /// On window close: saves manual edits in its diff panel and file viewer.
    pub(super) fn save_window_edits(&mut self) -> Result<(), String> {
        for d in [&mut self.file_panel, &mut self.diff].into_iter().flatten() {
            d.stop_edit()?;
        }
        Ok(())
    }

    /// Closing the last terminal also closes its window's panels. Check before removing it so a
    /// save conflict does not depend on being able to spawn another shell.
    pub(super) fn can_close_terminal(&mut self, id: usize) -> bool {
        self.tabs.len() != 1
            || !self.panes.contains_key(&id)
            || self.tabs[0].root.find_pane(&|other| other != id && self.panes.contains_key(&other)).is_some()
            || self.can_close_last_tab()
    }

    pub(super) fn can_close_last_tab(&mut self) -> bool {
        if self.tabs.len() == 1 {
            if let Err(message) = self.save_window_edits() {
                self.toast(message);
                return false;
            }
        }
        true
    }

    /// If exiting is blocked, bring the window that needs attention to the front.
    pub(super) fn diff_save_on_exit(&mut self) -> Result<(), String> {
        let current = self.cur_id();
        for id in self.window_ids() {
            self.switch_to(id);
            if let Err(message) = self.save_window_edits() {
                self.focus_window();
                return Err(message);
            }
        }
        if let Some(id) = current {
            self.switch_to(id);
        }
        Ok(())
    }

    /// Exit can no longer be cancelled (user insisted, or system is shutting down): anything that
    /// cannot be saved to its file is written to a rescue copy, and reported on next launch.
    pub(super) fn diff_rescue_on_exit(&mut self) {
        let current = self.cur_id();
        for id in self.window_ids() {
            self.switch_to(id);
            for d in [&mut self.file_panel, &mut self.diff].into_iter().flatten() {
                let Err(message) = d.stop_edit() else { continue };
                elog!("midterm: {message}");
                match d.rescue() {
                    Some(Ok(copy)) => elog!("midterm: {}", copy.display()),
                    Some(Err(e)) => elog!("midterm: {e}"),
                    None => {},
                }
            }
        }
        if let Some(id) = current {
            self.switch_to(id);
        }
    }

    /// ⌘F, ⌘G, and ⌘⇧G while the file viewer is focused: its find bar (`step`: next or previous).
    /// Returns false if not meant for it.
    pub(super) fn page_find(&mut self, step: Option<i32>) -> bool {
        let Some(d) = self.active_reader_mut().filter(|d| d.focused && d.is_page()) else { return false };
        let i = match step {
            None => d.open_find(),
            Some(_) if !d.find_open() => return false,
            Some(delta) => d.find_step(delta),
        };
        self.diff_intent(i);
        true
    }

    /// IME text input while the panel is focused. Returns true if consumed by the panel.
    pub(super) fn diff_text(&mut self, text: &str) -> bool {
        if !self.diff_focused() {
            return false;
        }
        if let Some(d) = self.active_reader_mut() {
            if d.commenting() {
                let i = d.comment_text(text);
                self.diff_intent(i);
            } else if d.finding() {
                let i = d.find_text(text);
                self.diff_intent(i);
            } else if d.editing() {
                let i = d.edit_text(text);
                self.diff_intent(i);
            }
        }
        true
    }

    /// Pasted text for the editor, its search box, or the comment being written. Returns false if
    /// the panel has nothing to type in: `⌘C` there copies a path meant for the terminal.
    pub(super) fn diff_paste(&mut self, text: &str) -> bool {
        let Some(d) = self.active_reader_mut().filter(|d| d.focused) else { return false };
        let i = if d.commenting() {
            d.comment_text(&crate::input::one_line(text))
        } else if d.editing() {
            d.edit_cmd("v", false, Some(text.into())).unwrap_or(Intent::None)
        } else {
            return false;
        };
        self.diff_intent(i);
        true
    }

    pub(super) fn diff_intent(&mut self, i: Intent) {
        match i {
            Intent::None => {},
            Intent::Redraw => self.redraw(),
            Intent::Close => self.close_diff(),
            Intent::Relayout => {
                self.relayout();
                self.redraw();
            },
            Intent::Copy(path) => {
                self.clipboard.set(&path);
                self.toast(crate::i18n::tf(crate::i18n::S::PathCopied, &[&path]));
            },
            Intent::Clipboard(text) => self.clipboard.set(&text),
            Intent::Reload => self.reload_reader(),
            Intent::Toast(msg) => self.toast(msg),
            Intent::Stale(msg) => {
                self.toast(msg);
                self.reload_reader();
            },
            Intent::SendReview(prompt, count) => {
                if let Some(pane) = self.agent_in_active_tab() {
                    return match self.prompt_agent(pane, &prompt) {
                        Ok(()) => {
                            self.toast(crate::i18n::tf(crate::i18n::S::DiffReviewSent, &[&count]));
                            self.redraw();
                        },
                        Err(why) => self.toast(crate::i18n::t(why)),
                    };
                }
                self.toast(crate::i18n::t(crate::i18n::S::DiffNoAgent));
            },
            Intent::ApplyHunk { file, hunk, stage } => self.apply_hunk(file, hunk, stage),
            Intent::Git(op) => {
                let Some((root, branch)) =
                    self.diff.as_ref().and_then(|d| d.set.as_ref()).map(|s| (s.root.clone(), s.branch.clone()))
                else {
                    return;
                };
                let label = crate::diff::tilde(&root);
                // A single key must not publish anything or clear the working tree.
                let (title, body, button) = match op {
                    Op::Push => (i18n::tf(S::ConfirmPushTitle, &[&branch]), S::ConfirmPushBody, S::DiffPushBtn),
                    Op::Stash => (i18n::tf(S::ConfirmStashTitle, &[&label]), S::ConfirmStashBody, S::StashButton),
                    Op::Commit(message) => return self.prompt_git_commit(root, message),
                    op => return self.git_start(root, op),
                };
                let action = PendingAction::Git(root, op);
                self.confirm =
                    Some(ConfirmDialog::new(title, i18n::t(body).into(), i18n::t(button).into(), false, action));
                self.redraw();
            },
            Intent::Unfocus => {
                if !self.diff_stop_edit() {
                    return;
                }
                if let Some(d) = self.active_reader_mut() {
                    d.focused = false;
                }
                self.redraw();
            },
        }
    }

    /// Stages or discards a hunk on a background thread: git may wait on another git process or slow disk.
    fn apply_hunk(&mut self, file: usize, hunk: usize, stage: bool) {
        let Some(d) = self.diff.as_mut().filter(|d| d.applying.is_none()) else { return };
        let Some((root, f)) = d.set.as_ref().and_then(|s| Some((s.root.clone(), s.files.get(file)?.clone()))) else {
            return;
        };
        let id = next_gen();
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("diff-apply".into()).spawn(move || {
            let done = match (stage, f.status) {
                (true, _) => i18n::t(S::DiffHunkStaged).into(),
                (false, crate::diff::Status::Untracked) => i18n::tf(S::DiffTrashed, &[&f.path]),
                (false, _) => i18n::t(S::DiffHunkDiscarded).into(),
            };
            let result = crate::diff::apply_hunk(&root, &f, hunk, stage).map(|()| done);
            let _ = proxy.send_event(UserEvent::HunkApplied(id, result));
        });
        match spawned {
            Ok(_) => d.applying = Some(id),
            Err(e) => self.toast(e.to_string()),
        }
    }

    pub(super) fn hunk_applied(&mut self, id: u64, result: Result<String, String>) {
        let open = self.switch_to_diff(id);
        self.toast(result.unwrap_or_else(|e| e));
        if let Some(d) = self.diff.as_mut().filter(|_| open) {
            d.applying = None;
            // Even on failure: disk contents have usually changed in the meantime.
            self.reload_diff();
        }
    }

    /// Runs a git command in the background. `git_done` tells how it went.
    pub(super) fn git_start(&mut self, root: PathBuf, op: Op) {
        let id = next_gen();
        let proxy = self.proxy.clone();
        let started = crate::gitrun::start(root, op, move |done| {
            let _ = proxy.send_event(UserEvent::Git(id, Box::new(done)));
        });
        match started {
            Ok(()) => {
                // No hunk can be staged or discarded meanwhile.
                if let Some(d) = self.diff.as_mut().filter(|d| d.applying.is_none()) {
                    d.applying = Some(id);
                }
                self.toast(i18n::t(S::GitRunning));
            },
            Err(e) => self.toast(e),
        }
    }

    pub(super) fn git_done(&mut self, id: u64, done: crate::gitrun::Done) {
        let open = self.switch_to_diff(id);
        self.toast(done.message());
        if let Some(d) = self.diff.as_mut().filter(|_| open) {
            d.applying = None;
            self.reload_diff();
        }
        match (done.op, done.result) {
            (Op::Worktree(branch), Ok(Some(path))) => self.open_worktree(path, Some(branch)),
            // A hook may have rejected it: the message is not lost.
            (Op::Commit(message), Err(_)) if self.input_dialog.is_none() && self.confirm.is_none() => {
                if let Some(root) =
                    self.diff.as_ref().filter(|_| open).and_then(|d| d.set.as_ref()).map(|s| s.root.clone())
                {
                    self.prompt_git_commit(root, message);
                }
            },
            _ => {},
        }
    }

    /// Non-⌘ keys while the panel is focused. Returns true if consumed.
    pub(super) fn diff_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.diff_focused() || self.cmd_held() {
            return false;
        }
        // ⌃⇥ still switches tabs, and ⌥⇥ switches windows.
        if (self.mods.control_key() || self.mods.alt_key()) && ev.logical_key == Key::Named(NamedKey::Tab) {
            return false;
        }
        let mods = self.mods;
        // On Linux, standard editor shortcuts also work without Shift.
        if mods.control_key() && !mods.alt_key() && self.active_reader().is_some_and(|d| d.editing()) {
            if let Key::Character(k) = ev.key_without_modifiers().as_ref() {
                let key = k.to_lowercase();
                if matches!(key.as_str(), "z" | "y" | "/")
                    || (cfg!(any(windows, target_os = "linux"))
                        && matches!(key.as_str(), "s" | "a" | "c" | "x" | "v" | "f"))
                {
                    if key == "f" {
                        return self.page_find(None);
                    }
                    let paste = (key == "v").then(|| self.clipboard.get());
                    if let Some(i) = self.active_reader_mut().and_then(|d| d.edit_cmd(&key, mods.shift_key(), paste)) {
                        self.diff_intent(i);
                        return true;
                    }
                }
            }
        }
        let Some(d) = self.active_reader_mut() else { return false };
        let i = d.key(ev, mods);
        self.diff_intent(i);
        true
    }

    /// ⌘ shortcuts related to the panel. Returns true if handled.
    pub(super) fn diff_cmd(&mut self, ev: &KeyEvent) -> bool {
        let (shift, alt, ctrl) = (self.mods.shift_key(), self.mods.alt_key(), self.mods.control_key());
        let key = match ev.key_without_modifiers().as_ref() {
            _ if ev.logical_key.as_ref() == Key::Character("/") => "/".into(),
            Key::Character(s) => s.to_lowercase(),
            Key::Named(NamedKey::ArrowLeft) => "←".into(),
            Key::Named(NamedKey::ArrowRight) => "→".into(),
            Key::Named(NamedKey::ArrowUp) => "↑".into(),
            Key::Named(NamedKey::ArrowDown) => "↓".into(),
            Key::Named(NamedKey::Backspace) => "⌫".into(),
            Key::Named(NamedKey::Enter) => "⏎".into(),
            _ => return false,
        };
        // While manually editing: ⌘S, ⌘Z, ⌘C, ⌘V… belong to the editor.
        if !alt && !ctrl && self.active_reader().is_some_and(|d| d.focused && d.editing()) {
            let paste = (key == "v").then(|| self.clipboard.get());
            if let Some(i) = self.active_reader_mut().and_then(|d| d.edit_cmd(&key, shift, paste)) {
                self.diff_intent(i);
                return true;
            }
        }
        if key == "e" && !alt && !ctrl && !shift {
            self.toggle_diff();
            return true;
        }
        let Some(d) = self.active_reader() else { return false };
        if !d.focused {
            // ⌘⌥→ from the rightmost terminal pane: move focus to the diff panel.
            let edge =
                self.focused_id().is_some_and(|id| layout::neighbor(&self.layout.panes, id, Dir::Right).is_none());
            if key == "→" && alt && !ctrl && !d.covers && edge {
                let i = self.active_reader_mut().map_or(Intent::None, |d| d.unfold());
                self.diff_intent(i);
                return true;
            }
            return false;
        }
        match key.as_str() {
            "w" if !shift => self.close_diff(),
            "←" if alt && !ctrl => {
                if !d.covers {
                    self.diff_intent(Intent::Unfocus);
                }
            },
            "↑" | "↓" if !alt && !ctrl && !shift => {
                let i = self.active_reader_mut().map(|d| d.edge(key == "↓")).unwrap_or(Intent::None);
                self.diff_intent(i);
            },
            "c" if !shift => {
                if let Some(p) = d.current_path() {
                    self.diff_intent(Intent::Copy(p));
                }
            },
            "⏎" if !alt && !ctrl && !shift => {
                if let Some((prompt, count)) = self.active_reader_mut().and_then(DiffView::take_review_prompt) {
                    self.diff_intent(Intent::SendReview(prompt, count));
                }
            },
            "r" => self.reload_reader(),
            "f" if !alt && !ctrl && !shift && d.is_page() => {
                self.page_find(None);
            },
            "g" if !alt && !ctrl && d.is_page() => {
                self.page_find(Some(if shift { -1 } else { 1 }));
            },
            // Terminal actions that make no sense while the panel is focused.
            "v" | "k" | "a" | "f" | "g" | "↑" | "↓" | "→" | "←" => {},
            _ => return false,
        }
        true
    }

    /// Mouse button event. Returns true if it was for the panel.
    pub(super) fn diff_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if state == ElementState::Pressed && self.web_pip_contains(x, y) {
            return false;
        }
        let Some(d) = self.active_reader_mut() else { return false };
        if state == ElementState::Released {
            if button == MouseButton::Left && d.release() {
                self.on_mouse_move(x, y);
                self.redraw();
                return true;
            }
            return false;
        }
        if button != MouseButton::Left {
            return d.contains(x, y);
        }
        let shift = self.mods.shift_key();
        let Some(d) = self.active_reader_mut() else { return false };
        match d.press(x, y, shift) {
            Some(i) => {
                self.diff_intent(i);
                true
            },
            None => {
                // Click in the terminal: save edits and return focus to it.
                if !self.diff_stop_edit() {
                    return true;
                }
                if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                    d.focused = false;
                    self.redraw();
                }
                false
            },
        }
    }

    /// Mouse movement event. Returns true if it was for the panel.
    pub(super) fn diff_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let busy = self.mouse.selecting.is_some() && self.mouse.left_down
            || self.mouse.reporting.is_some()
            || self.mouse.divider.is_some()
            || self.prefs.is_some()
            || self.palette.is_some();
        if busy {
            return false;
        }
        let dragging = self.active_reader_mut().is_some_and(|d| d.dragging());
        if !dragging && self.web_pip_contains(x, y) {
            return false;
        }
        let Some(d) = self.active_reader_mut() else { return false };
        let Some((intent, icon)) = d.mouse_move(x, y) else { return false };
        let inside = d.contains(x, y) || d.dragging();
        self.diff_intent(intent);
        if inside {
            self.set_cursor_icon(icon);
            let cleared = self.hovered_block.take().is_some()
                | self.hovered_link.take().is_some()
                | self.hovered_divider.take().is_some();
            if cleared {
                self.redraw();
            }
        }
        inside
    }

    /// Scroll wheel or trackpad event. Returns true if it was for the panel.
    pub(super) fn diff_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        let shift = self.mods.shift_key();
        let (cw, ch) = self.gfx.as_ref().map(|g| (g.fonts.cell_w, g.fonts.cell_h)).unwrap_or((8.0, 16.0));
        let Some(d) = self.active_reader_mut() else { return false };
        if !d.rect.contains(x, y) || d.folded {
            return false;
        }
        let (mut dx, mut dy) = match delta {
            MouseScrollDelta::LineDelta(dx, dy) => (dx * 3.0 * cw, dy * 3.0 * ch),
            MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32),
        };
        if shift && dx == 0.0 {
            std::mem::swap(&mut dx, &mut dy);
        }
        // One axis at a time: during a mostly vertical gesture, the trackpad does not pan horizontally.
        if dx.abs() > dy.abs() {
            dy = 0.0;
        } else {
            dx = 0.0;
        }
        let i = d.wheel(dx, dy, x, y);
        self.diff_intent(i);
        true
    }
}
