//! Tus procesos, para el panel de procesos: CPU, memoria, cuánto llevan en marcha, qué ejecutan y
//! en qué puertos escuchan, y lo que se usa de la máquina entera.
//!
//! Se leen con libproc, como los puertos, en un hilo que duerme mientras nadie pide una lectura:
//! con el panel cerrado no cuesta nada. La CPU de cada proceso sale de comparar su tiempo de CPU
//! con el de la lectura anterior. Los de otros usuarios (root y los demonios del sistema) no salen:
//! macOS no deja leerlos sin privilegios (`ps` es setuid) y tampoco se podrían parar.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

/// Una lectura más vieja que esto no sirve para calcular la CPU de ahora (el panel estaba
/// cerrado): se toman dos seguidas, separadas por `WARMUP`.
const STALE: Duration = Duration::from_secs(6);
const WARMUP: Duration = Duration::from_millis(300);

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    /// Nombre corto: `node`, `zsh`, `Google Chrome Helper (Renderer)`…
    pub name: String,
    /// Lo que ejecuta, abreviado como en el panel de puertos (`vite --port 3000`).
    pub command: String,
    /// App a la que pertenece (`Google Chrome` para sus ayudantes).
    pub app: Option<String>,
    pub cwd: Option<PathBuf>,
    /// El proceso y sus padres, del más cercano al más lejano: para saber qué panel lo lanzó.
    pub ancestors: Vec<u32>,
    /// CPU desde la lectura anterior, en % de un núcleo (100 = un núcleo entero, como en el
    /// Monitor de Actividad).
    pub cpu: f32,
    /// Memoria en bytes: la huella física, lo que el Monitor de Actividad llama «Memoria».
    pub mem: u64,
    pub started: SystemTime,
    /// Detenido (⌃Z o `SIGSTOP`).
    pub suspended: bool,
    /// Binario de macOS (Finder, Spotlight…): sale más apagado.
    pub system: bool,
    /// Puertos TCP en los que escucha.
    pub ports: Vec<u16>,
}

/// La máquina entera.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct System {
    /// Uso de todos los núcleos juntos (0–100).
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub pressure: Pressure,
}

/// Presión de memoria, como la gráfica del Monitor de Actividad.
pub use ffi::proc::Pressure;

pub struct Snapshot {
    pub procs: Vec<Proc>,
    pub system: System,
}

/// El hilo que lee los procesos. Se lanza la primera vez que hace falta y se queda dormido
/// esperando la siguiente petición.
pub struct Watcher {
    tx: mpsc::Sender<()>,
}

impl Watcher {
    /// `done` recibe cada lectura (desde el hilo de los procesos).
    pub fn spawn(done: impl Fn(Snapshot) + Send + 'static) -> Option<Watcher> {
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("procs".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut sampler = Sampler::new();
                while rx.recv().is_ok() {
                    // Varias peticiones seguidas cuentan como una.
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

/// Pide al proceso que termine (`SIGTERM`) o, con `force`, lo mata (`SIGKILL`).
pub fn stop(pid: u32, started: SystemTime, force: bool) -> bool {
    alive(pid, started) && crate::ports::signal(pid, force)
}

/// Sigue vivo el que arrancó en `started`: el sistema reutiliza los pids, y otro con el mismo no es
/// el que se quería parar. Un zombi (ha terminado y su padre aún no lo ha recogido) ya no cuenta.
pub fn alive(pid: u32, started: SystemTime) -> bool {
    ffi::proc::info(pid as i32).is_some_and(|i| !i.zombie && start_time(i.start_us) == started)
}

fn start_time(start_us: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_micros(start_us)
}

/// Procesos que no se ofrece parar: midterm mismo y `loginwindow` (cerraría la sesión).
pub fn protected(p: &Proc) -> bool {
    p.pid <= 1 || p.pid == std::process::id() || p.name == "loginwindow"
}

/// Lo que no cambia en la vida de un proceso: se lee una vez.
struct Fixed {
    name: String,
    command: String,
    app: Option<String>,
    system: bool,
}

/// Recuerda la lectura anterior para sacar la CPU por diferencia.
struct Sampler {
    /// Por pid y hora de arranque (un pid se puede reutilizar).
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

    /// Toma solo los contadores base de CPU y del sistema para calcular deltas en `read`, sin
    /// leer puertos, `cwd`, huella física ni argumentos que se descartarían.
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
            // En macOS falla con los procesos de otros usuarios.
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

/// El nombre con que se lanzó (`argv[0]`): Claude Code se llama como su versión en el ejecutable
/// y `pbi_name` se corta a 32 letras. Los shells de login empiezan por `-` (`-zsh`).
fn display_name(args: &[String], path: &str, comm: &str) -> String {
    let base = |s: &str| crate::ports::program_name(s.trim_end_matches('/')).trim_start_matches('-').trim().to_string();
    args.first()
        .map(|a| base(a))
        .filter(|s| !s.is_empty())
        .or_else(|| Some(base(path)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| comm.to_string())
}

/// La app (la primera `.app` de la ruta): los ayudantes de Chrome son de `Google Chrome`.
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
        // La CPU se contabiliza por ticks. En una VM pueden haber transcurrido
        // varios milisegundos de reloj sin que el proceso haya consumido siquiera un tick.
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
        // Se quería parar uno anterior con ese pid: este ni se toca.
        let before = started - Duration::from_secs(1);
        assert!(!alive(pid, before));
        assert!(!stop(pid, before, false) && !stop(pid, before, true));
        std::thread::sleep(Duration::from_millis(20));
        assert!(alive(pid, started));
        assert!(stop(pid, started, false));
        // Los procesos de consola no tienen ventana que atienda WM_CLOSE. Pasado el
        // plazo de cortesía, el panel fuerza su cierre.
        #[cfg(windows)]
        if alive(pid, started) {
            assert!(stop(pid, started, true));
        }
        // Hasta que el padre lo recoge es un zombi: ya no cuenta como vivo.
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
