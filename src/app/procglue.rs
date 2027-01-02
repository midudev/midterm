//! Process panel integration inside `App`: background polling thread while visible, rows (with
//! the midterm pane that spawned each process), and stopping processes.

use std::time::SystemTime;

use super::*;
use crate::procs::{self, Proc, Snapshot, System, Watcher};
use crate::smart::{Kind, ProcRow};

/// Polling interval while the process panel is visible.
const PROCS_EVERY: Duration = Duration::from_secs(2);
/// When stopping a process, poll frequently to see if it exited; if it refuses to stop gracefully,
/// escalate to force-kill (same as servers in the ports panel).
const STOP_POLL: Duration = Duration::from_millis(40);
const STOP_FORCE_AFTER: Duration = Duration::from_secs(2);
const STOP_GIVE_UP: Duration = Duration::from_secs(4);
/// A scan started before a process exited may still include it: ignore it for this long.
const STOPPED_FOR: Duration = Duration::from_secs(5);

/// Process panel state: the background watcher and latest snapshot.
#[derive(Default)]
pub(super) struct ProcsState {
    watcher: Option<Watcher>,
    pub(super) list: Vec<Proc>,
    system: System,
    loaded: bool,
    in_flight: bool,
    last: Option<Instant>,
    /// Processes currently being stopped.
    stopping: Vec<Stopping>,
    /// Recently exited PIDs and timestamps (so stale snapshots do not resurrect them).
    stopped: Vec<(u32, Instant)>,
}

struct Stopping {
    pid: u32,
    started: SystemTime,
    name: String,
    since: Instant,
    /// `SIGKILL` has already been sent.
    forced: bool,
}

impl App {
    /// Whether processes should be polled: the panel is visible (not occluded, covered, or folded)
    /// in some visible window.
    pub(super) fn wants_procs(&self) -> bool {
        self.windows().any(|w| {
            !w.occluded
                && !w.diff_covers
                && w.tabs
                    .get(w.active)
                    .is_some_and(|t| self.smart_in_tab(t, Kind::Procs).is_some_and(|id| !t.root.is_folded(id)))
        })
    }

    pub(super) fn request_procs(&mut self) {
        if self.procs.watcher.is_none() {
            let proxy = self.proxy.clone();
            self.procs.watcher = Watcher::spawn(move |snap| {
                let _ = proxy.send_event(UserEvent::Procs(Box::new(snap)));
            });
        }
        if let Some(w) = &self.procs.watcher {
            w.scan();
            self.procs.in_flight = true;
        }
    }

    pub(super) fn procs_loaded(&mut self, snap: Snapshot) {
        let now = Instant::now();
        let p = &mut self.procs;
        p.stopped.retain(|(_, at)| now.duration_since(*at) < STOPPED_FOR);
        p.list = snap.procs;
        p.list.retain(|x| !p.stopped.iter().any(|(pid, _)| *pid == x.pid));
        p.system = snap.system;
        p.loaded = true;
        p.in_flight = false;
        p.last = Some(now);
        self.redraw_all();
    }

    /// Processes annotated with the midterm pane that spawned each one (if any).
    pub(super) fn proc_rows<'a>(&self, list: &'a [Proc]) -> Vec<ProcRow<'a>> {
        let shells = self.pane_shells();
        let home = config::home_dir();
        list.iter()
            .map(|p| {
                let owner = p.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _)| s == pid));
                ProcRow {
                    proc: p,
                    pane: owner.map(|(_, id)| *id),
                    project: p.cwd.as_deref().map_or_else(String::new, |c| short_path(&home, c)),
                }
            })
            .collect()
    }

    /// Whether no snapshot has arrived yet, plus machine-wide usage totals.
    pub(super) fn procs_info(&self) -> (bool, System) {
        (!self.procs.loaded, self.procs.system)
    }

    /// PIDs currently being stopped (shown in their row).
    pub(super) fn procs_stopping(&self) -> impl Iterator<Item = u32> + '_ {
        self.procs.stopping.iter().map(|s| s.pid)
    }

    /// The shell PID of every midterm pane across all windows, paired with its pane ID.
    pub(super) fn pane_shells(&self) -> Vec<(u32, usize)> {
        let mut shells = Vec::new();
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    if let Some(p) = self.panes.get(&id) {
                        shells.push((p.pid(), id));
                    }
                });
            }
        }
        shells
    }

    /// Stops the process without confirmation: sends `SIGTERM` (or `SIGKILL` when `force` is set)
    /// and shows "Stopping…" on its row until it exits. Triggering again escalates immediately.
    pub(super) fn stop_proc(&mut self, pid: u32, force: bool) {
        if let Some(s) = self.procs.stopping.iter_mut().find(|s| s.pid == pid) {
            if !s.forced {
                s.forced = procs::stop(pid, s.started, true);
            }
            return;
        }
        let Some(p) = self.procs.list.iter().find(|p| p.pid == pid) else { return };
        let (name, started) = (p.name.clone(), p.started);
        if procs::protected(p) {
            self.toast(i18n::tf(S::SmartProcProtected, &[&name]));
            return;
        }
        if !procs::stop(pid, started, force) {
            self.toast(i18n::tf(S::SmartProcStopFailed, &[&name]));
            return;
        }
        self.procs.stopping.push(Stopping { pid, started, name, since: Instant::now(), forced: force });
        self.redraw_all();
    }

    /// Process panel timers: periodic scans while visible and polling stopping processes.
    /// Returns the next wake-up instant.
    pub(super) fn procs_wake(&mut self, now: Instant) -> Option<Instant> {
        let mut wake = self.stop_procs_wake(now);
        if self.wants_procs() && !self.procs.in_flight {
            let due = self.procs.last.map_or(now, |t| t + PROCS_EVERY);
            if now >= due {
                self.request_procs();
            } else {
                wake = Some(wake.map_or(due, |w| w.min(due)));
            }
        }
        wake
    }

    /// Checks whether stopping processes have exited: removes their row immediately (without
    /// waiting for the next scan) and force-kills stubborn ones.
    fn stop_procs_wake(&mut self, now: Instant) -> Option<Instant> {
        if self.procs.stopping.is_empty() {
            return None;
        }
        let mut done = Vec::new();
        let mut failed = Vec::new();
        self.procs.stopping.retain_mut(|s| {
            if !procs::alive(s.pid, s.started) {
                done.push((s.pid, std::mem::take(&mut s.name)));
                return false;
            }
            let waited = now.duration_since(s.since);
            if waited >= STOP_GIVE_UP {
                failed.push(std::mem::take(&mut s.name));
                return false;
            }
            if waited >= STOP_FORCE_AFTER && !s.forced {
                s.forced = procs::stop(s.pid, s.started, true);
            }
            true
        });
        for (pid, name) in done {
            self.procs.list.retain(|p| p.pid != pid);
            self.procs.stopped.push((pid, now));
            self.toast(i18n::tf(S::SmartProcStopped, &[&name, &pid]));
            // If it was listening on a port, clear its row in the ports panel right away too.
            self.ports_soon();
        }
        for name in failed {
            self.toast(i18n::tf(S::SmartProcStopFailed, &[&name]));
        }
        // One frame per tick: keeps the row spinner animating and removes finished rows.
        self.redraw_all();
        (!self.procs.stopping.is_empty()).then(|| now + STOP_POLL)
    }
}

/// Directory path abbreviated with `~` when inside the home directory.
pub(super) fn short_path(home: &std::path::Path, path: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
