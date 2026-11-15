//! El panel de procesos dentro de la App: el hilo que los lee mientras se ve, sus filas (con la
//! pestaña de midterm que lanzó cada uno) y pararlos.

use super::*;
use crate::procs::{self, Proc, Snapshot, System, Watcher};
use crate::smart::{Kind, ProcRow};

/// Cada cuánto se vuelven a leer mientras se ve el panel.
const PROCS_EVERY: Duration = Duration::from_secs(2);
/// Al parar un proceso se mira cada poco si ya ha terminado; si no lo hace por las buenas, se
/// mata (como con los servidores del panel de puertos).
const STOP_POLL: Duration = Duration::from_millis(40);
const STOP_FORCE_AFTER: Duration = Duration::from_secs(2);
const STOP_GIVE_UP: Duration = Duration::from_secs(4);
/// Una lectura que empezó antes de que muriera aún lo trae: se ignora durante este rato.
const STOPPED_FOR: Duration = Duration::from_secs(5);

/// Los procesos: el hilo que los lee y la última lectura.
#[derive(Default)]
pub(super) struct ProcsState {
    watcher: Option<Watcher>,
    list: Vec<Proc>,
    system: System,
    loaded: bool,
    in_flight: bool,
    last: Option<Instant>,
    /// Procesos que se están parando.
    stopping: Vec<Stopping>,
    /// Los que ya han terminado y cuándo (para no resucitarlos con una lectura vieja).
    stopped: Vec<(u32, Instant)>,
}

struct Stopping {
    pid: u32,
    name: String,
    since: Instant,
    /// Ya se le ha mandado `SIGKILL`.
    forced: bool,
}

impl App {
    /// Hay que leer los procesos: se ve su panel en alguna ventana.
    pub(super) fn wants_procs(&self) -> bool {
        self.windows().iter().any(|w| w.tabs.get(w.active).is_some_and(|t| self.smart_in_tab(t, Kind::Procs).is_some()))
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

    /// Los procesos, con el panel de midterm que lanzó cada uno (si lo lanzó uno).
    pub(super) fn proc_rows(&self) -> Vec<ProcRow> {
        let shells = self.pane_shells();
        let home = config::home_dir();
        self.procs
            .list
            .iter()
            .map(|p| {
                let owner = p.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _, _)| s == pid));
                ProcRow {
                    proc: p.clone(),
                    pane: owner.map(|(_, id, _)| *id),
                    place: owner.map(|(_, _, place)| place.clone()),
                    project: p.cwd.as_deref().map_or_else(String::new, |c| short_path(&home, c)),
                }
            })
            .collect()
    }

    /// Aún no hay lectura, y lo que se usa de la máquina entera.
    pub(super) fn procs_info(&self) -> (bool, System) {
        (!self.procs.loaded, self.procs.system)
    }

    /// Procesos que se están parando (su fila lo indica).
    pub(super) fn procs_stopping(&self) -> impl Iterator<Item = u32> + '_ {
        self.procs.stopping.iter().map(|s| s.pid)
    }

    /// El shell de cada panel de midterm (de todas las ventanas), con el panel y dónde está.
    pub(super) fn pane_shells(&self) -> Vec<(u32, usize, String)> {
        let mut shells = Vec::new();
        for win in self.windows() {
            for (ti, tab) in win.tabs.iter().enumerate() {
                let mut ids = Vec::new();
                tab.root.panes(&mut ids);
                for id in ids {
                    if let Some(p) = self.panes.get(&id) {
                        let place = if win.current {
                            i18n::tf(S::SmartTab, &[&(ti + 1)])
                        } else {
                            i18n::tf(S::SmartOtherWindowTab, &[&(ti + 1)])
                        };
                        shells.push((p.pid(), id, place));
                    }
                }
            }
        }
        shells
    }

    /// Para el proceso sin preguntar: `SIGTERM` (o, con `force`, `SIGKILL`) y su fila dice
    /// «Parando…» hasta que termina. Pedirlo otra vez mientras tanto lo mata ya.
    pub(super) fn stop_proc(&mut self, pid: u32, force: bool) {
        if let Some(s) = self.procs.stopping.iter_mut().find(|s| s.pid == pid) {
            if !s.forced {
                s.forced = procs::stop(pid, true);
            }
            return;
        }
        let Some(p) = self.procs.list.iter().find(|p| p.pid == pid) else { return };
        let name = p.name.clone();
        if procs::protected(p) {
            self.toast(i18n::tf(S::SmartProcProtected, &[&name]));
            return;
        }
        if !procs::stop(pid, force) {
            self.toast(i18n::tf(S::SmartProcStopFailed, &[&name]));
            return;
        }
        self.procs.stopping.push(Stopping { pid, name, since: Instant::now(), forced: force });
        self.redraw_all();
    }

    /// Temporizadores del panel de procesos: las lecturas mientras se ve y los procesos que se
    /// están parando. Devuelve cuándo volver a mirar.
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

    /// Mira si los que se paran ya han terminado: su fila se va en el momento (sin esperar a la
    /// siguiente lectura) y, si se resisten, se matan.
    fn stop_procs_wake(&mut self, now: Instant) -> Option<Instant> {
        if self.procs.stopping.is_empty() {
            return None;
        }
        let mut done = Vec::new();
        let mut failed = Vec::new();
        self.procs.stopping.retain_mut(|s| {
            if !procs::alive(s.pid) {
                done.push((s.pid, std::mem::take(&mut s.name)));
                return false;
            }
            let waited = now.duration_since(s.since);
            if waited >= STOP_GIVE_UP {
                failed.push(std::mem::take(&mut s.name));
                return false;
            }
            if waited >= STOP_FORCE_AFTER && !s.forced {
                s.forced = procs::stop(s.pid, true);
            }
            true
        });
        for (pid, name) in done {
            self.procs.list.retain(|p| p.pid != pid);
            self.procs.stopped.push((pid, now));
            self.toast(i18n::tf(S::SmartProcStopped, &[&name, &pid]));
            // Si escuchaba en un puerto, que su fila del panel de puertos también se vaya ya.
            self.ports_soon();
        }
        for name in failed {
            self.toast(i18n::tf(S::SmartProcStopFailed, &[&name]));
        }
        // Un frame por vuelta: el indicador de la fila se mueve y la que ha terminado se va.
        self.redraw_all();
        (!self.procs.stopping.is_empty()).then(|| now + STOP_POLL)
    }
}

/// La carpeta, abreviada con `~` dentro de la de casa.
pub(super) fn short_path(home: &std::path::Path, path: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
