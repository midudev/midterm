//! Save the session on exit (and periodically while midterm is open, in case of a sudden crash)
//! and restore it on launch: windows (with screen placement), tabs, panes, and each terminal's
//! visible screen. File format and terminal snapshots live in `crate::restore`.

use super::*;
use crate::restore::{self, BlockState, Frame, NodeState, Restored, Session, TabState, WinState};
use crate::smart::{Kind, SmartPane};
use winit::dpi::LogicalPosition;

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Agents => "agents",
        Kind::Ports => "ports",
        Kind::Procs => "procs",
    }
}

pub(super) fn kind_of(name: &str) -> Option<Kind> {
    match name {
        "agents" => Some(Kind::Agents),
        "ports" => Some(Kind::Ports),
        "procs" => Some(Kind::Procs),
        _ => None,
    }
}

/// Disabled during benchmark runs (every run must start identically; `scripts/bench/lib.sh` always
/// sets the window size) and in secondary midterm instances (`restore::owned`).
fn enabled() -> bool {
    // An invocation with --shell opens a standalone session independent of the usual one.
    #[cfg(windows)]
    if crate::pane::windows::SHELL.get().is_some() {
        return false;
    }
    std::env::var_os("MIDTERM_BENCH_SIZE").is_none() && restore::owned()
}

/// Maximum frequency for autosaving the session while midterm is running (when activity occurs).
const AUTOSAVE_EVERY: Duration = Duration::from_secs(10);

/// Autosave: while midterm is open, save the session once `AUTOSAVE_EVERY` elapses after activity
/// (stays idle when no events occur), so an abrupt crash does not lose tabs or conversations. Only
/// terminals that produced output since the previous save are snapshotted again.
#[derive(Default)]
pub(super) struct Autosave {
    /// When the next save is due; `None` if nothing has happened since the last save.
    due: Option<Instant>,
    /// Last saved snapshot per terminal.
    shots: HashMap<usize, Shot>,
    /// Previous `session.toml` without timestamp: skip rewriting if unchanged.
    written: String,
    /// Run timestamp and counter used to generate unique terminal snapshot filenames.
    run: u64,
    seq: u64,
    /// In-flight background save thread and the `written` payload it will commit.
    writing: Option<(std::thread::JoinHandle<std::io::Result<()>>, String)>,
    /// Current launch is marked tentative in case it crashes immediately (see `restore::begin`).
    on_trial: bool,
}

struct Shot {
    /// `Shared::last_output` at snapshot time: if unchanged, the previous snapshot is still valid.
    output: Option<Instant>,
    resume: bool,
    file: Option<String>,
    blocks: Vec<BlockState>,
}

impl Autosave {
    /// Reap an in-flight save; blocks if `wait` is true. Returns false if still running.
    fn settle(&mut self, wait: bool) -> bool {
        let Some((job, text)) = self.writing.take_if(|(job, _)| wait || job.is_finished()) else {
            return self.writing.is_none();
        };
        match job.join().unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into())) {
            Ok(()) => self.written = text,
            Err(e) => {
                elog!("midterm: session: {e}");
                // This save may not have hit disk: force a full dump next time.
                self.shots.clear();
                self.written.clear();
            },
        }
        true
    }

    /// Snapshot terminal `id` and its blocks: reuse the previous one if nothing was written since
    /// (or if a fullscreen app is covering the screen); otherwise write a new file listed in `fresh`.
    fn shot(
        &mut self,
        id: usize,
        p: &Pane,
        resume: bool,
        fresh: &mut Vec<(String, Vec<u8>)>,
    ) -> Option<(String, Vec<BlockState>)> {
        let old = |a: &Autosave| a.shots.get(&id).and_then(|s| Some((s.file.clone()?, s.blocks.clone())));
        let s = p.shared.lock();
        let output = s.last_output;
        if self.shots.get(&id).is_some_and(|c| c.output == output && c.resume == resume) {
            return old(self);
        }
        let Some((screen, blocks)) = restore::snapshot(&s, resume) else { return old(self) };
        drop(s);
        let file = (!screen.is_empty()).then(|| {
            if self.run == 0 {
                self.run = restore::now_secs();
            }
            self.seq += 1;
            let name = format!("{}-{}.ans", self.run, self.seq);
            fresh.push((name.clone(), screen));
            name
        });
        let shot = file.clone().map(|f| (f, blocks.clone()));
        self.shots.insert(id, Shot { output, resume, file, blocks });
        shot
    }
}

/// Hands out the conversations found (whether deduced from the title, pane and id) so that none
/// ends up in two panes.
fn one_pane_each(mut found: Vec<(bool, usize, String)>) -> HashMap<usize, String> {
    crate::sort::ascending(&mut found);
    let mut used = std::collections::HashSet::new();
    found.into_iter().filter(|(.., id)| used.insert(id.clone())).map(|(_, pane, id)| (pane, id)).collect()
}

#[test]
fn a_codex_thread_is_resumed_in_a_single_pane() {
    let f = |titled: bool, pane: usize, id: &str| (titled, pane, id.to_string());
    let out = one_pane_each(vec![f(true, 1, "a"), f(true, 3, "b"), f(false, 2, "a"), f(true, 4, "b"), f(true, 5, "c")]);
    let mut out: Vec<_> = out.iter().map(|(pane, id)| (*pane, id.as_str())).collect();
    crate::sort::ascending(&mut out);
    assert_eq!(out, [(2, "a"), (3, "b"), (5, "c")]);
}

/// Strategy for capturing each terminal's visible screen.
enum Shots<'a> {
    /// On exit: dump everything into `N.ans` files in a fresh directory (see `restore::save`).
    Exit(&'a mut Vec<(String, Vec<u8>)>),
    /// While running: see `Autosave::shot`.
    Live(&'a mut Autosave, &'a mut Vec<(String, Vec<u8>)>),
    /// None: layout shape only (for undo-close, see `reopenglue`).
    Bare,
}

/// Compute size and position to reopen a window where it was. Position is restored only if the top
/// strip (tab bar) falls on an available display; if its monitor was disconnected, let macOS place
/// it. When displays are asleep macOS reports none, so trust the saved coordinates.
pub(super) fn place(
    el: &ActiveEventLoop,
    f: Option<Frame>,
) -> (Option<LogicalSize<f64>>, Option<LogicalPosition<f64>>) {
    let ok = |v: f64| v.is_finite() && v.abs() < 1e6;
    let Some(f) = f.filter(|f| ok(f.x) && ok(f.y) && ok(f.w) && ok(f.h) && f.w >= 100.0 && f.h >= 100.0) else {
        return (None, None);
    };
    let monitors: Vec<_> = el.available_monitors().collect();
    let reachable = monitors.is_empty()
        || monitors.iter().any(|m| {
            let s = m.scale_factor();
            let (p, z) = (m.position().to_logical::<f64>(s), m.size().to_logical::<f64>(s));
            let w = (f.x + f.w).min(p.x + z.width) - f.x.max(p.x);
            let h = (f.y + 40.0).min(p.y + z.height) - f.y.max(p.y);
            w >= 80.0 && h >= 20.0
        });
    (Some(LogicalSize::new(f.w, f.h)), reachable.then(|| LogicalPosition::new(f.x, f.y)))
}

impl App {
    /// Load the session to restore on launch, if enabled.
    /// With `restore_session = false`, the session is not restored, but the sidebar still opens
    /// collapsed if left that way; returned separately (true = collapsed).
    pub(super) fn session_to_restore(&mut self) -> (Option<Session>, bool) {
        if self.preserve_saved_session || !enabled() {
            return (None, false);
        }
        let mut aside = None;
        let saved = restore::begin().and_then(|to| {
            aside = to;
            restore::load()
        });
        self.autosave.on_trial = true;
        if let Some(to) = aside {
            self.startup_error = Some(i18n::tf(S::SessionSetAside, &[&crate::diff::tilde(&to)]));
        }
        let saved = match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.preserve_saved_session = true;
                let message = if error.kind() == std::io::ErrorKind::Unsupported {
                    S::SessionIncompatible
                } else {
                    S::SessionUnreadable
                };
                self.startup_error = Some(i18n::t(message).into());
                return (None, false);
            },
        };
        let closed = saved.as_ref().is_some_and(|s| s.sidebar_closed);
        (saved.filter(|_| self.cfg.restore_session), closed)
    }

    /// Whether the most recently used window (see `stamp`) has the sidebar collapsed.
    fn front_sidebar_closed(&mut self) -> bool {
        let home = self.cur_id();
        let mut front: Option<(u64, bool)> = None;
        for id in self.window_ids() {
            self.switch_to(id);
            if front.is_none_or(|(s, _)| self.stamp > s) {
                front = Some((self.stamp, !self.sidebar.open));
            }
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
        front.is_some_and(|(_, closed)| closed)
    }

    /// Current window's position and size on screen.
    fn window_frame(&self) -> Option<Frame> {
        let g = self.gfx.as_ref()?;
        let s = g.window.scale_factor();
        let pos = g.window.outer_position().ok()?.to_logical::<f64>(s);
        let size = g.window.inner_size().to_logical::<f64>(s);
        let fullscreen = g.window.fullscreen().is_some();
        Some(Frame { x: pos.x, y: pos.y, w: size.width, h: size.height, fullscreen })
    }

    /// Save the session on exit. Windows with no tabs (e.g. the last one closed) still record their
    /// frame so the next launch opens there.
    pub(super) fn save_session(&mut self) {
        self.session_survived();
        // With no window created we never finished starting: leave the saved session untouched.
        if self.preserve_saved_session || self.gfx.is_none() && self.others.is_empty() || !enabled() {
            return;
        }
        // Both write into the same directory.
        self.autosave.settle(true);
        let mut screens = Vec::new();
        let session = if self.cfg.restore_session {
            self.collect_session(&mut Shots::Exit(&mut screens))
        } else {
            Session { sidebar_closed: self.front_sidebar_closed(), ..Session::new() }
        };
        if let Err(e) = restore::save(&session, &screens) {
            elog!("midterm: session: {e}");
        }
    }

    /// Mark the restored session as having survived startup without crashing.
    fn session_survived(&mut self) {
        if std::mem::take(&mut self.autosave.on_trial) {
            restore::survived();
        }
    }

    /// Autosave tick (see `Autosave`), called after each batch of events: mark activity and save
    /// once due. Returns the next wake deadline.
    pub(super) fn autosave_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        match self.autosave.due {
            None => self.autosave.due = Some(now + AUTOSAVE_EVERY),
            Some(t) if now >= t => {
                self.autosave.due = None;
                self.session_survived();
                if self.autosave.settle(false) {
                    self.autosave();
                } else {
                    // Previous write is still in progress (slow disk): defer to the next interval.
                    self.autosave.due = Some(now + AUTOSAVE_EVERY);
                }
            },
            Some(_) => {},
        }
        self.autosave.due
    }

    fn autosave(&mut self) {
        if self.preserve_saved_session
            || !self.cfg.restore_session
            || self.gfx.is_none() && self.others.is_empty()
            || !enabled()
        {
            return;
        }
        let mut auto = std::mem::take(&mut self.autosave);
        let mut fresh = Vec::new();
        let mut session = self.collect_session(&mut Shots::Live(&mut auto, &mut fresh));
        // Drop snapshots for closed terminals.
        let live: std::collections::HashSet<usize> = self.panes.keys().copied().collect();
        auto.shots.retain(|id, _| live.contains(id));
        session.saved = 0;
        let text = toml::to_string(&session).unwrap_or_default();
        if text != auto.written {
            session.saved = restore::now_secs();
            let write = std::thread::Builder::new().name("autosave".into());
            match write.spawn(move || restore::save_live(&session, &fresh)) {
                Ok(job) => auto.writing = Some((job, text)),
                Err(e) => {
                    elog!("midterm: session: {e}");
                    auto.shots.clear();
                },
            }
        }
        self.autosave = auto;
    }

    /// Snapshot the current session: windows, tabs, and panes (capturing terminal screens per
    /// `shots`).
    fn collect_session(&mut self, shots: &mut Shots) -> Session {
        let mut session = Session::new();
        let mut wins: Vec<(u64, WinState)> = Vec::new();
        let mut last: Option<(u64, Frame)> = None;
        let home = self.cur_id();
        // While midterm is open, wait for none: a missing one is recorded next time.
        let codex = self.codex_threads(!matches!(shots, Shots::Live(..)));
        for id in self.window_ids() {
            self.switch_to(id);
            let frame = self.window_frame();
            if let Some(f) = frame.filter(|_| last.is_none_or(|(s, _)| self.stamp > s)) {
                last = Some((self.stamp, f));
            }
            if self.tabs.is_empty() {
                continue;
            }
            // Tabs still showing only the start screen have nothing to restore.
            let keep: Vec<usize> = (0..self.tabs.len()).filter(|&i| !self.home_only_tab(i)).collect();
            if keep.is_empty() {
                continue;
            }
            let active = keep.iter().rposition(|&i| i <= self.active).unwrap_or(0);
            let tabs = keep.iter().map(|&i| self.save_tab(i, &codex, shots)).collect();
            let sidebar = self.sidebar.chosen.unwrap_or(0.0);
            let sidebar_closed = !self.sidebar.open;
            wins.push((self.stamp, WinState { frame, zoom: self.zoom, sidebar, sidebar_closed, active, tabs }));
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
        crate::sort::by_key(&mut wins, |(stamp, _)| *stamp);
        session.windows = wins.into_iter().map(|(_, w)| w).collect();
        session.last = last.map(|(_, f)| f);
        session.sidebar_closed = self.front_sidebar_closed();
        session
    }

    /// Capture the shape of tab `ti` (or just pane `only`), without terminal screen contents:
    /// those are captured when dropped (see `reopenglue`).
    pub(super) fn tab_shape(&self, ti: usize, only: Option<usize>) -> TabState {
        let codex = self.codex_threads(true);
        match only {
            None => self.save_tab(ti, &codex, &mut Shots::Bare),
            Some(id) => {
                let mut nodes = Vec::new();
                self.save_node(&Node::leaf(id), &mut nodes, &mut Vec::new(), &codex, &mut Shots::Bare);
                TabState { nodes, ..Default::default() }
            },
        }
    }

    /// The conversation of each pane running Codex, across all windows, if known. Each one goes to a
    /// single pane: the one where Codex reported it before one where it is deduced from the title.
    /// Those that need a lookup are looked up right away (`wait`) or on another thread, for the
    /// next time.
    pub(super) fn codex_threads(&self, wait: bool) -> HashMap<usize, String> {
        use crate::codexresume::Thread;
        let mut found = Vec::new();
        let mut asks = Vec::new();
        for (&pane, p) in &self.panes {
            match p.codex_thread(wait) {
                Thread::Told(id) => found.push((false, pane, id)),
                Thread::Titled(id) => found.push((true, pane, id)),
                Thread::Ask(asked, query) => asks.push((pane, asked, query)),
                Thread::Unknown => {},
            }
        }
        if !asks.is_empty() {
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                for (pane, asked, query) in asks {
                    let _ = proxy.send_event(UserEvent::CodexThread(pane, asked, query.run()));
                }
            });
        }
        one_pane_each(found)
    }

    fn save_tab(&self, i: usize, codex: &HashMap<usize, String>, shots: &mut Shots) -> TabState {
        let tab = &self.tabs[i];
        let mut nodes = Vec::new();
        let mut leaves = Vec::new();
        self.save_node(&tab.root, &mut nodes, &mut leaves, codex, shots);
        let mut floats = Vec::new();
        for f in &tab.root.floats {
            let mut one = Vec::new();
            self.save_node(&Node::leaf(f.id), &mut one, &mut leaves, codex, shots);
            floats.push(restore::FloatState {
                node: one.pop().unwrap_or_default(),
                size: [f.size.0, f.size.1],
                offset: [f.offset.0, f.offset.1],
                right: f.anchor.0,
                bottom: f.anchor.1,
                pill: f.pill,
                pinned: f.pinned,
            });
        }
        let at = |id: usize| leaves.iter().position(|l| *l == id);
        TabState {
            name: tab.custom_name.clone(),
            focused: at(tab.focused).unwrap_or(0),
            maximized: tab.maximized.and_then(at),
            floats,
            nodes,
        }
    }

    fn save_node(
        &self,
        n: &Node,
        nodes: &mut Vec<NodeState>,
        leaves: &mut Vec<usize>,
        codex: &HashMap<usize, String>,
        shots: &mut Shots,
    ) {
        match n {
            Node::Split { horizontal, ratio, a, b } => {
                nodes.push(NodeState {
                    kind: "split".into(),
                    horizontal: *horizontal,
                    ratio: *ratio,
                    ..Default::default()
                });
                self.save_node(a, nodes, leaves, codex, shots);
                self.save_node(b, nodes, leaves, codex, shots);
            },
            Node::Leaf { id, folded } => {
                leaves.push(*id);
                let mut st = NodeState { kind: "term".into(), folded: *folded, ..Default::default() };
                if let Some(s) = self.smart.get(id) {
                    st.kind = kind_name(s.kind).into();
                } else if let Some(w) = self.webs.get(id) {
                    st.kind = "web".into();
                    st.url = Some(w.view.as_ref().and_then(|v| v.url()).unwrap_or_else(|| w.url.clone()));
                } else if let Some(p) = self.panes.get(id) {
                    st.cwd = p.cwd().map(|c| c.to_string_lossy().into_owned());
                    #[cfg(windows)]
                    {
                        st.profile.clone_from(&p.profile);
                    }
                    st.set_conversation(p.agent, &p.foreground_pids(), codex.get(id));
                    if st.continues().is_some_and(|a| self.agent_elsewhere(a, *id)) {
                        st.agent_continue = None;
                    }
                    let resume = st.resume().is_some();
                    let shot = match shots {
                        Shots::Exit(screens) => {
                            let (screen, blocks) = restore::capture(&mut p.shared.lock(), resume);
                            (!screen.is_empty()).then(|| {
                                let name = format!("{}.ans", screens.len());
                                screens.push((name.clone(), screen));
                                (name, blocks)
                            })
                        },
                        Shots::Live(auto, fresh) => auto.shot(*id, p, resume, fresh),
                        Shots::Bare => None,
                    };
                    if let Some((name, blocks)) = shot {
                        st.screen = Some(name);
                        st.blocks = blocks;
                    }
                }
                nodes.push(st);
            },
        }
    }

    /// Whether `agent` also runs in a pane other than `pane`: resuming its latest conversation could
    /// then open the same one twice.
    pub(super) fn agent_elsewhere(&self, agent: crate::agents::Agent, pane: usize) -> bool {
        self.panes.iter().any(|(id, p)| *id != pane && p.agent == Some(agent))
    }

    /// Open saved session windows from oldest to frontmost (leaving the frontmost active). The
    /// first window is already open in place (see `resumed`). Returns false if no tabs were restored.
    pub(super) fn restore_windows(&mut self, el: &ActiveEventLoop, s: Session) -> bool {
        let mut any = false;
        for (i, w) in s.windows.iter().enumerate() {
            if i > 0 {
                let (size, pos) = place(el, w.frame);
                if !self.open_bare_window(el, pos, size, w.zoom) {
                    continue;
                }
            }
            self.sidebar.chosen = (w.sidebar > 0.0).then_some(w.sidebar);
            self.sidebar.open = crate::sidebar::open_by_default() && !w.sidebar_closed;
            for t in &w.tabs {
                self.restore_tab(t, s.saved);
            }
            if self.tabs.is_empty() {
                // An empty window is reaped in `reap_windows` (if nothing restores in any window,
                // the first one stays open for the default new tab).
                continue;
            }
            any = true;
            self.active = w.active.min(self.tabs.len() - 1);
            self.structure_changed();
            if w.frame.is_some_and(|f| f.fullscreen) {
                if let Some(g) = &self.gfx {
                    g.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                }
            }
        }
        any
    }

    fn restore_tab(&mut self, t: &TabState, saved: u64) {
        if let Some(tab) = self.build_tab(t, &mut |n| Self::restored(n, saved)) {
            self.tabs.push(tab);
        }
    }

    /// Rebuild a tab: recreate the tree with fresh ids and spawn each terminal at its target size,
    /// seeded with the screen content returned by `restored` for its leaf.
    pub(super) fn build_tab(&mut self, t: &TabState, restored: &mut dyn FnMut(&NodeState) -> Restored) -> Option<Tab> {
        let mut leaves = Vec::new();
        let mut root = self.build_node(&mut t.nodes.iter(), &mut leaves)?;
        let mut floats = Vec::new();
        for f in &t.floats {
            if let Some(Node::Leaf { id, .. }) = self.build_node(&mut std::slice::from_ref(&f.node).iter(), &mut leaves)
            {
                floats.push(crate::layout::Float {
                    id,
                    size: (f.size[0].max(1.0), f.size[1].max(1.0)),
                    offset: (f.offset[0].max(0.0), f.offset[1].max(0.0)),
                    anchor: (f.right, f.bottom),
                    pill: f.pill,
                    pinned: f.pinned,
                });
            }
        }
        let mut rects = Vec::new();
        if let Some(content) = self.content_rect() {
            root.layout(content, &self.sizes(), &mut rects, &mut Vec::new());
        }
        let mut terms = 0;
        for &(id, n) in &leaves {
            let ok = match kind_of(&n.kind) {
                // Don't load the page (or initialize WebKit) until the pane is actually shown.
                None if n.kind == "web" => {
                    let url = n.url.clone().unwrap_or_else(|| "about:blank".into());
                    self.webs.insert(id, crate::webpane::WebPane::new(url));
                    true
                },
                Some(k) => {
                    self.smart.insert(id, SmartPane::new(k));
                    true
                },
                None => {
                    // Folded, not even two letters would fit, and then zsh does not use its line editor:
                    // it would never run the command that resumes the agent. With midterm open, folding
                    // does not shrink it either.
                    let dims = rects
                        .iter()
                        .find(|(i, _)| *i == id && !n.folded)
                        .map_or(Dims { cols: 80, rows: 24 }, |(_, r)| self.dims_for(*r));
                    let cwd = n.cwd.as_ref().map(PathBuf::from);
                    #[cfg(windows)]
                    let ok = match n
                        .profile
                        .as_deref()
                        .filter(|s| crate::pane::windows::restorable(s) && crate::pane::windows::resolve(s).is_ok())
                    {
                        Some(shell) => self.spawn_profile(id, cwd, dims, Some(restored(n)), Some(shell.to_owned())),
                        None => self.spawn_pane_as(id, cwd, dims, Some(restored(n))),
                    };
                    #[cfg(unix)]
                    let ok = self.spawn_pane_as(id, cwd, dims, Some(restored(n)));
                    terms += ok as usize;
                    ok
                },
            };
            if !ok {
                if let Some(i) = floats.iter().position(|f: &crate::layout::Float| f.id == id) {
                    floats.remove(i);
                    continue;
                }
                root = root.remove(id)?;
            }
        }
        let mut ids = Vec::new();
        root.panes(&mut ids);
        ids.extend(floats.iter().map(|f| f.id));
        // Without terminals, smart/web panes do not stay alone (matching `close_orphan_tab`).
        if terms == 0 {
            for id in ids {
                self.smart.remove(&id);
                self.webs.remove(&id);
            }
            return None;
        }
        let focused = leaves.get(t.focused).map(|(id, _)| *id).filter(|id| ids.contains(id)).unwrap_or(ids[0]);
        let maximized = t.maximized.and_then(|i| leaves.get(i)).map(|(id, _)| *id).filter(|id| ids.contains(id));
        let mut tab = Tab::new(crate::layout::Root { tree: root, floats }, focused, maximized);
        tab.custom_name = t.name.clone();
        Some(tab)
    }

    /// Rebuild one node from the saved preorder tree with fresh ids, recording each leaf in `leaves`.
    fn build_node<'a>(
        &mut self,
        it: &mut std::slice::Iter<'a, NodeState>,
        leaves: &mut Vec<(usize, &'a NodeState)>,
    ) -> Option<Node> {
        let n = it.next()?;
        if n.kind == "split" {
            let a = self.build_node(it, leaves)?;
            let b = self.build_node(it, leaves)?;
            let ratio = if n.ratio.is_finite() { n.ratio.clamp(0.02, 0.98) } else { 0.5 };
            return Some(Node::Split { horizontal: n.horizontal, ratio, a: Box::new(a), b: Box::new(b) });
        }
        // Legacy agents pane from older sessions: agents now live in the sidebar.
        if n.kind != "term" && n.kind != "web" && kind_of(&n.kind).is_none() || n.kind == "agents" {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        leaves.push((id, n));
        Some(Node::Leaf { id, folded: n.folded })
    }

    /// Payload for a restored terminal: its saved screen with a subtle timestamp banner below, plus
    /// any agent resume command (leading space keeps it out of shell history). The banner sits in
    /// its own commandless block so it does not count as output of the last command.
    fn restored(n: &NodeState, saved: u64) -> Restored {
        let mut screen = n.screen.as_deref().map(restore::read_screen).unwrap_or_default();
        let mut blocks = n.blocks.clone();
        let mut banner = None;
        if !screen.is_empty() {
            let when = restore::local_time(saved, i18n::t(S::SessionDate));
            let text = i18n::tf(S::SessionRestored, &[&when]);
            banner = Some(restore::add_banner(&mut screen, &mut blocks, &text));
        }
        Restored { screen, blocks, run: n.resume(), banner }
    }
}
