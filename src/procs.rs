//! User processes for the processes panel: CPU, memory, uptime, command, listening ports,
//! and overall machine usage.
//!
//! Read via libproc, like ports, on a thread that sleeps while no sample is requested:
//! when the panel is closed it costs nothing. Each process's CPU is computed by comparing its
//! CPU time with the previous sample. Other users' processes (root and system daemons) are
//! excluded: macOS disallows reading them without privileges (`ps` is setuid) and they could
//! not be stopped anyway.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

/// A sample older than this cannot be used to compute current CPU (the panel was closed):
/// two back-to-back samples are taken, separated by `WARMUP`.
const STALE: Duration = Duration::from_secs(6);
const WARMUP: Duration = Duration::from_millis(300);

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    /// Short name: `node`, `zsh`, `Google Chrome Helper (Renderer)`…
    pub name: String,
    /// What it runs, abbreviated as in the ports panel (`vite --port 3000`).
    pub command: String,
    /// Owning app (`Google Chrome` for its helpers).
    pub app: Option<String>,
    pub cwd: Option<PathBuf>,
    /// The process and its parents, nearest to farthest: used to match which pane spawned it.
    pub ancestors: Vec<u32>,
    /// CPU since the previous sample, as % of one core (100 = one full core, like Activity
    /// Monitor).
    pub cpu: f32,
    /// Memory in bytes: physical footprint, what Activity Monitor calls "Memory".
    pub mem: u64,
    pub started: SystemTime,
    /// Suspended (⌃Z or `SIGSTOP`).
    pub suspended: bool,
    /// macOS system binary (Finder, Spotlight…): rendered dimmed.
    pub system: bool,
    /// Listening TCP ports.
    pub ports: Vec<u16>,
}

/// Whole machine metrics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct System {
    /// Usage across all cores combined (0–100).
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub pressure: Pressure,
}

/// Memory pressure, matching Activity Monitor's graph.
pub use ffi::proc::Pressure;

pub struct Snapshot {
    pub procs: Vec<Proc>,
    pub system: System,
}

/// The thread that samples processes. Spawned on first use and sleeps waiting for the next request.
pub struct Watcher {
    tx: mpsc::Sender<()>,
}

impl Watcher {
    /// `done` receives each snapshot (on the processes thread).
    pub fn spawn(done: impl Fn(Snapshot) + Send + 'static) -> Option<Watcher> {
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("procs".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut sampler = Sampler::new();
                while rx.recv().is_ok() {
                    // Coalesce consecutive requests into one.
                    while rx.try_recv().is_ok() {}
                    done(sampler.sample());
                }
            })
            .ok()?;
        Some(Watcher { tx })
    }

    pub fn scan(&self) {
        let _ = self.tx.send(());
    }
}

/// Asks the process to exit (`SIGTERM`) or, with `force`, kills it (`SIGKILL`).
pub fn stop(pid: u32, started: SystemTime, force: bool) -> bool {
    alive(pid, started) && crate::ports::signal(pid, force)
}

/// Whether the process started at `started` is still alive: the OS reuses PIDs, so another process
/// with the same PID is not the intended target. A zombie (exited, not yet reaped) no longer counts.
pub fn alive(pid: u32, started: SystemTime) -> bool {
    ffi::proc::info(pid as i32).is_some_and(|i| !i.zombie && start_time(i.start_us) == started)
}

fn start_time(start_us: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_micros(start_us)
}

/// Processes we never offer to stop: midterm itself and `loginwindow` (would log out the session).
pub fn protected(p: &Proc) -> bool {
    p.pid <= 1 || p.pid == std::process::id() || p.name == "loginwindow"
}

/// Fields that do not change over a process's lifetime: read once.
struct Fixed {
    name: String,
    command: String,
    app: Option<String>,
    system: bool,
}

/// Remembers the previous sample to compute CPU deltas.
struct Sampler {
    /// Keyed by PID and start time (PIDs can be reused).
    fixed: HashMap<(u32, u64), Fixed>,
    cpu_ns: HashMap<(u32, u64), u64>,
    at: Option<Instant>,
    ticks: Option<ffi::proc::CpuTimes>,
}

fn cpu_percent(ns: u64, previous_ns: Option<u64>, elapsed_ns: Option<f64>) -> f32 {
    match (elapsed_ns, previous_ns) {
        (Some(elapsed), Some(before)) => (ns.saturating_sub(before) as f64 / elapsed * 100.0) as f32,
        _ => 0.0,
    }
}

impl Sampler {
    fn new() -> Sampler {
        Sampler { fixed: HashMap::new(), cpu_ns: HashMap::new(), at: None, ticks: None }
    }

    fn sample(&mut self) -> Snapshot {
        if self.at.is_none_or(|t| t.elapsed() > STALE) {
            self.warmup();
            std::thread::sleep(WARMUP);
        }
        self.read()
    }

    /// Captures only baseline CPU and system counters for deltas in `read`, skipping ports, `cwd`,
    /// physical footprint, and args that would be discarded.
    fn warmup(&mut self) {
        let now = Instant::now();
        let me = ffi::proc::current_uid();
        let mut cpu_ns = HashMap::new();
        for pid in ffi::proc::all_pids() {
            let Some(task) = ffi::proc::task(pid as i32) else { continue };
            if task.info.uid != me || task.info.zombie {
                continue;
            }
            cpu_ns.insert((pid, task.info.start_us), task.cpu_ns);
        }
        self.cpu_ns = cpu_ns;
        self.ticks = ffi::proc::cpu_times().or(self.ticks);
        self.at = Some(now);
    }

    fn read(&mut self) -> Snapshot {
        let now = Instant::now();
        let elapsed = self.at.map(|t| now.duration_since(t).as_nanos() as f64).filter(|e| *e > 0.0);
        let me = ffi::proc::current_uid();
        let mut raw = Vec::new();
        for pid in ffi::proc::all_pids() {
            // On macOS this fails for other users' processes.
            let Some(task) = ffi::proc::task(pid as i32) else { continue };
            if task.info.uid != me || task.info.zombie {
                continue;
            }
            raw.push((pid, task));
        }
        let parent: HashMap<u32, u32> = raw.iter().map(|(pid, t)| (*pid, t.info.ppid)).collect();
        let mut cpu_ns = HashMap::with_capacity(raw.len());
        let mut procs = Vec::with_capacity(raw.len());
        for (pid, task) in raw {
            let info = &task.info;
            let start_us = info.start_us;
            let key = (pid, start_us);
            let cpu = cpu_percent(task.cpu_ns, self.cpu_ns.get(&key).copied(), elapsed);
            cpu_ns.insert(key, task.cpu_ns);
            let fixed = self.fixed.entry(key).or_insert_with(|| read_fixed(pid, info));
            let mut ancestors = vec![pid];
            while let Some(&pp) = parent.get(ancestors.last().unwrap()) {
                if pp <= 1 || ancestors.len() > 64 || ancestors.contains(&pp) {
                    break;
                }
                ancestors.push(pp);
            }
            procs.push(Proc {
                pid,
                name: fixed.name.clone(),
                command: fixed.command.clone(),
                app: fixed.app.clone(),
                #[cfg(unix)]
                cwd: crate::pane::process_cwd(pid).filter(|c| c.as_os_str() != "/"),
                #[cfg(windows)]
                cwd: crate::pane::windows::ancestor_cwd(&ancestors),
                ancestors,
                cpu,
                #[cfg(unix)]
                mem: ffi::proc::footprint(pid as i32).unwrap_or(task.resident),
                #[cfg(windows)]
                mem: task.resident,
                started: start_time(start_us),
                suspended: info.stopped,
                system: fixed.system,
                ports: crate::ports::listening_ports(pid),
            });
        }
        self.fixed.retain(|k, _| cpu_ns.contains_key(k));
        self.cpu_ns = cpu_ns;
        self.at = Some(now);
        Snapshot { procs, system: self.system() }
    }

    fn system(&mut self) -> System {
        let ticks = ffi::proc::cpu_times();
        let cpu = match (self.ticks, ticks) {
            (Some(a), Some(b)) => {
                let busy = b.busy.wrapping_sub(a.busy);
                let total = busy.wrapping_add(b.idle.wrapping_sub(a.idle));
                if total > 0 && busy <= total {
                    busy as f32 / total as f32 * 100.0
                } else {
                    0.0
                }
            },
            _ => 0.0,
        };
        self.ticks = ticks.or(self.ticks);
        let mem = ffi::proc::memory().unwrap_or_default();
        System { cpu, mem_used: mem.used, mem_total: mem.total, pressure: ffi::proc::pressure() }
    }
}

fn read_fixed(pid: u32, info: &ffi::proc::Info) -> Fixed {
    let args = crate::ports::process_args(pid);
    let path = crate::ports::process_path(pid).unwrap_or_default();
    let name = display_name(&args, &path, &info.name);
    Fixed {
        command: crate::ports::command_label(&args, &name),
        app: app_name(&path),
        system: crate::ports::system_binary(&path),
        name,
    }
}

/// The name it was launched with (`argv[0]`): Claude Code's executable is named after its version,
/// and `pbi_name` is truncated to 32 chars. Login shells start with `-` (`-zsh`).
fn display_name(args: &[String], path: &str, comm: &str) -> String {
    let base = |s: &str| crate::ports::program_name(s.trim_end_matches('/')).trim_start_matches('-').trim().to_string();
    args.first()
        .map(|a| base(a))
        .filter(|s| !s.is_empty())
        .or_else(|| Some(base(path)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| comm.to_string())
}

/// Owning app (the first `.app` in the path): Chrome helpers belong to `Google Chrome`.
fn app_name(path: &str) -> Option<String> {
    let end = path.find(".app/")?;
    let start = path[..end].rfind('/').map_or(0, |i| i + 1);
    Some(path[start..end].to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_our_own_process_and_the_machine() {
        let mut s = Sampler::new();
        let snap = s.read();
        let me = snap.procs.iter().find(|p| p.pid == std::process::id()).expect("own process");
        assert!(me.mem > 0);
        assert!(!me.name.is_empty());
        assert!(me.started <= SystemTime::now());
        assert_eq!(me.ancestors[0], std::process::id());
        assert!(protected(me) && alive(me.pid, me.started));
        assert_eq!(me.cpu, 0.0);
        // CPU time is accounted in ticks. On a VM several wall-clock milliseconds may
        // elapse before the process is charged even a single tick.
        let until = Instant::now() + Duration::from_secs(2);
        let snap = loop {
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(5) {
                std::hint::black_box(t.elapsed());
            }
            let snap = s.read();
            let me = snap.procs.iter().find(|p| p.pid == std::process::id()).unwrap();
            if me.cpu > 0.0 {
                break snap;
            }
            assert!(Instant::now() < until, "cpu {}", me.cpu);
        };
        let sys = snap.system;
        assert!(sys.mem_total > 0 && sys.mem_used > 0 && sys.mem_used <= sys.mem_total);
        assert!((0.0..=100.0).contains(&sys.cpu));
    }

    #[test]
    fn cpu_is_a_percentage_of_one_core() {
        assert_eq!(cpu_percent(550, Some(500), Some(200.0)), 25.0);
        assert_eq!(cpu_percent(900, Some(500), Some(200.0)), 200.0);
    }

    #[test]
    fn stops_a_child_and_notices() {
        #[cfg(windows)]
        let mut child = crate::os::command(platform::system32().join("ping.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(unix)]
        let Ok(mut child) = std::process::Command::new("sleep").arg("30").spawn() else {
            return;
        };
        let pid = child.id();
        let started = start_time(ffi::proc::info(pid as i32).unwrap().start_us);
        assert!(alive(pid, started));
        // Intended to stop an earlier process with that PID: leave this one untouched.
        let before = started - Duration::from_secs(1);
        assert!(!alive(pid, before));
        assert!(!stop(pid, before, false) && !stop(pid, before, true));
        std::thread::sleep(Duration::from_millis(20));
        assert!(alive(pid, started));
        assert!(stop(pid, started, false));
        // Console processes have no window to handle WM_CLOSE. After the grace period,
        // the panel forces termination.
        #[cfg(windows)]
        if alive(pid, started) {
            assert!(stop(pid, started, true));
        }
        // Until reaped by its parent it is a zombie: no longer counts as alive.
        let until = Instant::now() + Duration::from_secs(2);
        while alive(pid, started) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(pid, started));
        let _ = child.wait();
    }

    #[test]
    fn names_and_apps() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(display_name(&a(&["-zsh"]), "/bin/zsh", "zsh"), "zsh");
        assert_eq!(display_name(&a(&["claude", "--resume"]), "/Users/x/.local/share/claude/2.1.3", "2.1.3"), "claude");
        assert_eq!(display_name(&[], "/opt/homebrew/bin/node", "node"), "node");
        assert_eq!(display_name(&[], "", "launchd"), "launchd");
        assert_eq!(
            app_name("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)"),
            Some("Google Chrome".into())
        );
        assert_eq!(app_name("/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder"), Some("Finder".into()));
        assert_eq!(app_name("/opt/homebrew/bin/node"), None);
    }
}
