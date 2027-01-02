//! The start screen inside the App (the view lives in `crate::home`): which panes show it,
//! routing keyboard and mouse events to it, and launching the agent when the message is sent.
//!
//! The screen covers a normal terminal whose shell is already running: on send, the agent
//! command is pasted into that shell (as soon as it is ready for line editing) and the screen
//! is dismissed.

use super::*;
use std::path::Path;

use crate::home::{Home, Intent as HomeIntent};

/// Maximum time to wait for the shell's first prompt before writing the agent command; after
/// that it is written anyway (the shell will read it once ready).
const PROMPT_WAIT: Duration = Duration::from_secs(4);
/// Duration of the start screen fade-out as it reveals its terminal (or agent).
const HOME_OUT: Duration = Duration::from_millis(220);

/// Private key sequence that `midterm.zsh` binds to `_midterm_nohist_line`: the next accepted
/// line is omitted from zsh history.
const NO_HISTORY_KEY: &[u8] = b"\x1b[7717~";

/// Start on the home screen when `enabled` (from `config.start_screen`), except during benchmark
/// runs and when given a startup command (`MIDTERM_RUN`), which expect a shell. `MIDTERM_HOME=1`
/// or `0` overrides the setting.
pub(super) fn at_start(enabled: bool) -> bool {
    #[cfg(windows)]
    if crate::pane::windows::SHELL.get().is_some() {
        return false;
    }
    let set = |k: &str| std::env::var_os(k).is_some();
    std::env::var("MIDTERM_HOME").map_or(enabled && !set("MIDTERM_BENCH_SIZE") && !set("MIDTERM_RUN"), |v| v == "1")
}

/// zsh is already in line-editing mode (`133;B` has arrived): the terminal is in raw mode. Right
/// after the prompt is drawn (`133;A`) it is not yet, so anything written then is echoed by the
/// OS and truncated past 1 KB.
fn editing(p: &Pane) -> bool {
    let s = p.shared.lock();
    s.at_prompt && s.input_at.is_some()
}

impl App {
    /// The focused pane is showing the start screen (and owns keyboard input).
    pub(super) fn home_focused(&self) -> Option<usize> {
        if self.diff_focused() || self.sidebar.focused {
            return None;
        }
        self.focused_id().filter(|id| self.homes.contains_key(id))
    }

    /// The start screen under the mouse (among visible panes).
    fn home_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.diff_covers() || self.palette.is_some() || self.prefs.is_some() {
            return None;
        }
        self.pane_at(x, y).map(|(id, _)| id).filter(|id| self.homes.contains_key(id))
    }

    /// Opens a new floating card with the start screen in `cwd` (or in the current directory).
    pub(super) fn new_home_tab(&mut self, cwd: Option<PathBuf>) {
        if self.active_is_home() {
            let id = self.tabs[self.active].focused;
            if let Some(dir) = cwd {
                self.home_cd(id, dir);
            } else {
                self.focus_pane(id);
                self.redraw();
            }
            return;
        }
        let cwd = cwd.or_else(|| self.term_pane().and_then(|p| p.cwd()));
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let Some(id) = self.spawn_pane(cwd, dims) else { return };
        self.attach_home(id);
        self.insert_auto_card(id, None);
    }

    /// The start screen `home`, just removed from pane `id`, fades out over the underlying
    /// terminal instead of vanishing abruptly (with animations disabled, it disappears directly).
    pub(super) fn leave_home(&mut self, id: usize, home: Home) {
        let still = self.occluded || self.gfx.is_none() || crate::anim::reduced();
        // Alone in its space it had no card: the terminal's card fades in with it (`chrome_for`).
        let bare = !self.layout.cards.iter().any(|g| g.id == id);
        self.home_leaving = (!still).then(|| (id, home, Instant::now(), bare));
    }

    /// Remaining opacity of the departing start screen (`leave_home`); `None` once finished.
    pub(super) fn home_leaving_alpha(&self, now: Instant) -> Option<f32> {
        let (_, _, at, _) = self.home_leaving.as_ref()?;
        let k = now.saturating_duration_since(*at).as_secs_f32() / (HOME_OUT.as_secs_f32() * crate::anim::slow());
        (k < 1.0).then(|| 1.0 - crate::anim::ease_in_out(k))
    }

    pub(super) fn attach_home(&mut self, id: usize) {
        let cwd = self.panes.get(&id).and_then(|p| p.cwd()).unwrap_or_else(config::home_dir);
        let mut home = Home::new(cwd);
        for (&agent, list) in &self.home_models {
            home.set_models(agent, list.clone());
        }
        for &agent in &self.home_models_fetching {
            home.set_models_loading(agent, true);
        }
        let agent = home.current_agent();
        self.homes.insert(id, home);
        self.home_ensure_models(agent);
        self.tick_sidebar_usage(Instant::now());
    }

    /// Drops start screens (and pending commands) for panes that no longer exist.
    pub(super) fn prune_homes(&mut self) {
        let panes = &self.panes;
        self.homes.retain(|id, _| panes.contains_key(id));
        self.home_pending.retain(|id, _| panes.contains_key(id));
    }

    /// The tab contains only start screens: do not persist it in the session.
    pub(super) fn home_only_tab(&self, i: usize) -> bool {
        self.tabs.get(i).is_some_and(|t| t.root.find_pane(&|id| !self.homes.contains_key(&id)).is_none())
    }

    // ───────────────────────── Start screen intents ─────────────────────────

    pub(super) fn home_intent(&mut self, id: usize, i: HomeIntent) {
        match i {
            HomeIntent::None => {},
            HomeIntent::Redraw => self.redraw(),
            HomeIntent::Launch => self.home_launch(id),
            HomeIntent::Terminal => {
                if let Some(h) = self.homes.remove(&id) {
                    self.leave_home(id, h);
                }
                self.set_cursor_icon(CursorIcon::Default);
                self.blink_epoch = Instant::now();
                self.structure_changed();
            },
            HomeIntent::Attach => self.home_pick(id, false),
            HomeIntent::ChooseFolder => self.home_pick(id, true),
            HomeIntent::Dictate => self.home_dictate(id),
            HomeIntent::FolderMenu => {
                self.tick_sidebar_usage(Instant::now());
                let list = self.home_projects(id);
                if let Some(h) = self.homes.get_mut(&id) {
                    h.set_projects(list);
                }
                self.redraw();
            },
            HomeIntent::LoadModels(agent) => {
                self.home_ensure_models(agent);
                self.redraw();
            },
            HomeIntent::Cd(dir) => self.home_cd(id, dir),
            HomeIntent::Copy(text) => {
                self.clipboard.set(&text);
                self.redraw();
            },
        }
    }

    /// Starts a background CLI model lookup if needed (without duplicating in-flight requests).
    pub(super) fn home_ensure_models(&mut self, agent: crate::agents::Agent) {
        if !crate::models::supports_cli_fetch(agent)
            || self.home_models_fetching.contains(&agent)
            || (self.home_models_fetched.contains(&agent) && crate::models::cache_is_fresh(agent))
        {
            return;
        }
        if crate::models::cache_is_fresh(agent) && !self.home_models.contains_key(&agent) {
            let cached = crate::models::instant_models(agent);
            if !cached.is_empty() {
                self.home_models_fetched.insert(agent);
                self.home_models.insert(agent, cached);
                return;
            }
        }
        self.home_models_fetching.insert(agent);
        for h in self.homes.values_mut() {
            h.set_models_loading(agent, true);
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let list = crate::models::fetch_cli_models(agent).unwrap_or_default();
            let _ = proxy.send_event(UserEvent::HomeModels(agent, list));
        });
    }

    /// Models for `agent` arrived from the background thread.
    pub(super) fn home_models_loaded(&mut self, agent: crate::agents::Agent, list: Vec<crate::models::ModelOption>) {
        self.home_models_fetching.remove(&agent);
        self.home_models_fetched.insert(agent);
        if !list.is_empty() {
            self.home_models.insert(agent, list.clone());
        }
        for h in self.homes.values_mut() {
            h.set_models(agent, list.clone());
        }
        self.redraw();
    }

    /// Writes the agent command into the pane's shell and dismisses the start screen. If the
    /// shell is not yet editing the line, waits until it is (`home_flush`).
    pub(super) fn home_launch(&mut self, id: usize) {
        let (Some(home), Some(pane)) = (self.homes.get(&id), self.panes.get(&id)) else { return };
        let cmd = home.launch_command(&pane.shell_name);
        if let Some(h) = self.homes.remove(&id) {
            self.record_agent_project(h.cwd());
            self.leave_home(id, h);
        }
        let Some(p) = self.panes.get(&id) else { return };
        // Without zsh shell integration, prompt marks do not arrive: write immediately.
        let marks = self.cfg.shell_integration && p.shell_name == "zsh";
        // Sent as a paste, the command arrives all at once. If typed character by character, zsh
        // redraws and highlights on every char, making long prompts slow (3000 chars, ~1 s).
        // zsh handles bracketed paste even before enabling it (it enables it right after the mark).
        let mode = if marks { TermMode::BRACKETED_PASTE } else { *p.shared.lock().term.mode() };
        // This command is not user-typed: keep it out of history. With marks, the private key
        // tells zsh; without them, a leading space does (HIST_IGNORE_SPACE, bash `ignorespace`).
        // The leading space also keeps it out of the ↑ menu and autosuggestions.
        // ⌃U afterwards, in case the shell already had text typed (or didn't recognize the key).
        let mut bytes = if marks { NO_HISTORY_KEY.to_vec() } else { Vec::new() };
        bytes.extend_from_slice(input::clear_command(&p.shell_name));
        bytes.extend(input::paste_bytes(&format!(" {cmd}"), mode));
        bytes.push(b'\r');
        // With marks we know when it starts: until then the pane hides the shell, and then clears
        // what it printed (the prompt and command). Only the agent is shown.
        if marks {
            p.shared.lock().veil = Some(Instant::now());
        }
        let await_prompt = marks
            || (cfg!(windows)
                && self.cfg.shell_integration
                && matches!(p.shell_name.as_str(), "pwsh" | "powershell" | "bash"));
        if !await_prompt || editing(p) {
            p.write(bytes);
        } else {
            self.home_pending.insert(id, (bytes, Instant::now()));
        }
        self.set_cursor_icon(CursorIcon::Default);
        self.blink_epoch = Instant::now();
        self.structure_changed();
    }

    /// The pane's shell produced output: if it was waiting for an agent command and is now in
    /// line-editing mode (or has timed out waiting), write the command.
    pub(super) fn home_flush(&mut self, id: usize) {
        let Some((_, since)) = self.home_pending.get(&id) else { return };
        if since.elapsed() < PROMPT_WAIT && !self.panes.get(&id).is_some_and(editing) {
            return;
        }
        if let (Some((bytes, _)), Some(p)) = (self.home_pending.remove(&id), self.panes.get(&id)) {
            p.write(bytes);
        }
    }

    /// Switch directory: respawn the underlying shell there (in the same slot of the tab) so the
    /// agent starts in it without a visible `cd`.
    fn home_cd(&mut self, id: usize, dir: PathBuf) {
        let Some(mut home) = self.homes.remove(&id) else { return };
        let dims = self.panes.get(&id).map_or(Dims { cols: 80, rows: 24 }, |p| p.dims);
        let new = self.next_id;
        self.next_id += 1;
        if !self.spawn_pane_as(new, Some(dir.clone()), dims, None) {
            self.homes.insert(id, home);
            return;
        }
        for tab in &mut self.tabs {
            if tab.root.replace(id, new) && tab.focused == id {
                tab.focused = new;
            }
        }
        self.panes.remove(&id);
        crate::home::remember_folder(&dir);
        home.set_cwd(dir);
        self.homes.insert(new, home);
        self.structure_changed();
        self.redraw();
    }

    /// Records that an agent was used in `dir` during this session (in addition to `recent`).
    pub(super) fn record_agent_project(&mut self, dir: &Path) {
        if !dir.is_absolute() || dir == config::home_dir() {
            return;
        }
        let now = crate::restore::now_secs();
        self.live_agent_projects.entry(dir.to_path_buf()).and_modify(|ts| *ts = (*ts).max(now)).or_insert(now);
        crate::home::remember_folder(dir);
    }

    /// Refreshes the folder list in open start screens (in case agent records arrived while the
    /// menu was open).
    pub(super) fn refresh_home_projects(&mut self) {
        let ids: Vec<usize> = self.homes.keys().copied().collect();
        for id in ids {
            let list = self.home_projects(id);
            if let Some(h) = self.homes.get_mut(&id) {
                h.set_projects(list);
            }
        }
    }

    /// Folders for the menu: the screen's current folder, the last 7 projects used in the
    /// terminal with agents (most recent first), and home to start without a project.
    fn home_projects(&self, id: usize) -> Vec<PathBuf> {
        const MAX_PROJECTS: usize = 7;
        let home = config::home_dir();
        let mut out: Vec<PathBuf> = self.homes.get(&id).map(|h| h.cwd().to_path_buf()).into_iter().collect();

        let mut by_dir: HashMap<PathBuf, u64> = HashMap::new();
        for (dir, ts) in &self.sidebar_usage.recent_projects {
            if dir != &home {
                by_dir.entry(dir.clone()).and_modify(|t| *t = (*t).max(*ts)).or_insert(*ts);
            }
        }
        for (dir, ts) in &self.live_agent_projects {
            if dir != &home {
                by_dir.entry(dir.clone()).and_modify(|t| *t = (*t).max(*ts)).or_insert(*ts);
            }
        }
        let mut recent: Vec<(PathBuf, u64)> = by_dir.into_iter().collect();
        crate::sort::by_key(&mut recent, |(p, ts)| (std::cmp::Reverse(*ts), p.clone()));

        let room = MAX_PROJECTS.saturating_sub(out.iter().filter(|p| **p != home).count());
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in recent.into_iter().map(|(dir, _)| dir).chain(crate::home::recent_folders()) {
            if dir != home && !out.contains(&dir) && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        // Filter to those that still exist. If a network drive stalls, offer them without statting.
        static DISK: crate::aside::Aside = crate::aside::Aside::new("home-stat");
        let all = dirs.clone();
        let found = DISK.ask(Duration::from_millis(100), move || {
            dirs.into_iter().filter(|d| d.is_dir()).take(room).collect::<Vec<_>>()
        });
        out.extend(found.unwrap_or_else(|| all.into_iter().take(room).collect()));
        if !out.contains(&home) {
            out.push(home);
        }
        out
    }

    /// System dialog to pick files (or a folder), starting in the start screen's directory: the
    /// selection arrives as `UserEvent::Picked`.
    fn home_pick(&self, id: usize, folder: bool) {
        let dir = self.homes.get(&id).map(|h| h.cwd().to_path_buf());
        self.pick(Some(id), folder, dir.as_deref());
    }

    /// New project (sidebar button): pick its folder and open a session there.
    pub(super) fn pick_project(&self) {
        self.pick(None, true, None);
    }

    /// System dialog to pick files or a folder for start screen `pane` (or, with `None`, to open
    /// a session in the chosen folder): the selection arrives as `UserEvent::Picked`.
    fn pick(&self, pane: Option<usize>, folder: bool, dir: Option<&Path>) {
        let proxy = std::sync::Mutex::new(self.proxy.clone());
        crate::dialog::pick(self.gfx.as_ref().map(|g| &*g.window), folder, dir, move |paths| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Picked { pane, folder, paths });
            }
        });
    }

    /// Dialog selection result: either the working directory or files to attach to the message.
    pub(super) fn home_picked(&mut self, id: usize, folder: bool, paths: Vec<PathBuf>) {
        if let Some(g) = &self.gfx {
            g.window.focus_window();
        }
        if folder {
            if let Some(dir) = paths.into_iter().next() {
                self.home_cd(id, dir);
            }
        } else if let Some(h) = self.homes.get_mut(&id) {
            h.add_paths(&paths);
            self.redraw();
        }
    }

    // ───────────────────────── Keyboard and mouse ─────────────────────────

    /// Non-⌘ keys while the start screen is focused. Returns true if consumed.
    pub(super) fn home_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.home_focused() else { return false };
        if self.voice_key(id, ev) {
            return true;
        }
        let mods = self.mods;
        let Some(h) = self.homes.get_mut(&id) else { return false };
        let i = h.key(ev, mods);
        self.home_intent(id, i);
        true
    }

    /// ⌘ shortcuts for editing the message. Returns true if handled.
    pub(super) fn home_cmd(&mut self, ev: &KeyEvent) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let mods = self.mods;
        let Some(i) = self.homes.get_mut(&id).and_then(|h| h.cmd_key(ev, mods)) else { return false };
        self.home_intent(id, i);
        true
    }

    /// Text input (IME, dictation, paste) for the focused start screen. Returns true if consumed.
    pub(super) fn home_text(&mut self, text: &str) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let Some(h) = self.homes.get_mut(&id) else { return false };
        h.insert(text);
        self.redraw();
        true
    }

    /// Files (pasted or dropped) for the focused start screen. Returns true if consumed.
    pub(super) fn home_paths(&mut self, paths: &[PathBuf]) -> bool {
        let Some(id) = self.home_focused() else { return false };
        self.voice_commit(id);
        let Some(h) = self.homes.get_mut(&id) else { return false };
        h.add_paths(paths);
        self.redraw();
        true
    }

    pub(super) fn home_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.home_at(x, y) else { return false };
        if state == ElementState::Pressed && button == MouseButton::Left {
            if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                d.focused = false;
            }
            self.focus_pane(id);
            // Clicking anything other than the microphone keeps what was dictated and stops listening.
            if !self.homes.get(&id).is_some_and(|h| h.mic_at(x, y)) {
                self.voice_cancel();
            }
            let i = self.homes.get_mut(&id).map_or(HomeIntent::None, |h| h.press(x, y));
            self.home_intent(id, i);
            self.redraw();
        }
        true
    }

    /// Mouse hover: highlights its buttons. Returns true if over a start screen.
    pub(super) fn home_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.mouse.divider.is_some() || self.mouse.left_down && self.mouse.selecting.is_some() {
            return false;
        }
        let over = self.home_at(x, y);
        let mut redraw = false;
        for (id, h) in self.homes.iter_mut() {
            if Some(*id) != over && h.leave() {
                redraw = true;
            }
        }
        let Some(id) = over else {
            if redraw {
                self.redraw();
            }
            return false;
        };
        let (changed, icon) = self.homes.get_mut(&id).map_or((false, CursorIcon::Default), |h| h.mouse_move(x, y));
        self.set_cursor_icon(icon);
        self.hovered_divider = None;
        if changed || redraw {
            self.redraw();
        }
        true
    }

    /// Scrolling over a start screen scrolls its message (not the terminal underneath).
    /// Returns true if over one.
    pub(super) fn home_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.home_at(x, y) else { return false };
        if self.homes.get_mut(&id).is_some_and(|h| h.wheel(delta)) {
            self.redraw();
        }
        true
    }
}
