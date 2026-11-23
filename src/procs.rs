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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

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
pub fn stop(pid: u32, force: bool) -> bool {
    crate::ports::stop(pid, force)
}

/// Sigue vivo. Un zombi (ha terminado y su padre aún no lo ha recogido) ya no cuenta.
pub fn alive(pid: u32) -> bool {
    mac::bsd_info(pid).is_some_and(|b| b.pbi_status != libc::SZOMB)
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
    /// `mach_timebase_info`: los tiempos de CPU van en ticks de `mach_absolute_time`.
    timebase: (u64, u64),
    /// Por pid y hora de arranque (un pid se puede reutilizar).
    fixed: HashMap<(u32, u64), Fixed>,
    cpu_ns: HashMap<(u32, u64), u64>,
    at: Option<Instant>,
    ticks: Option<[u32; 4]>,
}

fn cpu_percent(ns: u64, previous_ns: Option<u64>, elapsed_ns: Option<f64>) -> f32 {
    match (elapsed_ns, previous_ns) {
        (Some(elapsed), Some(before)) => (ns.saturating_sub(before) as f64 / elapsed * 100.0) as f32,
        _ => 0.0,
    }
}

impl Sampler {
    fn new() -> Sampler {
        let (numer, denom) = ffi::proc::timebase();
        Sampler {
            timebase: (numer as u64, denom as u64),
            fixed: HashMap::new(),
            cpu_ns: HashMap::new(),
            at: None,
            ticks: None,
        }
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
        let me = rustix::process::getuid().as_raw();
        let mut cpu_ns = HashMap::new();
        for pid in mac::all_pids() {
            let Some(info) = mac::task_info(pid) else { continue };
            let b = &info.pbsd;
            if b.pbi_uid != me || b.pbi_status == libc::SZOMB {
                continue;
            }
            let start_us = b.pbi_start_tvsec * 1_000_000 + b.pbi_start_tvusec;
            let ns = (info.ptinfo.pti_total_user + info.ptinfo.pti_total_system) * self.timebase.0 / self.timebase.1;
            cpu_ns.insert((pid, start_us), ns);
        }
        self.cpu_ns = cpu_ns;
        self.ticks = ffi::proc::cpu_ticks().or(self.ticks);
        self.at = Some(now);
    }

    fn read(&mut self) -> Snapshot {
        let now = Instant::now();
        let elapsed = self.at.map(|t| now.duration_since(t).as_nanos() as f64).filter(|e| *e > 0.0);
        let me = rustix::process::getuid().as_raw();
        let mut raw = Vec::new();
        for pid in mac::all_pids() {
            // Falla con los procesos de otros usuarios.
            let Some(info) = mac::task_info(pid) else { continue };
            let b = &info.pbsd;
            if b.pbi_uid != me || b.pbi_status == libc::SZOMB {
                continue;
            }
            raw.push((pid, info));
        }
        let parent: HashMap<u32, u32> = raw.iter().map(|(pid, i)| (*pid, i.pbsd.pbi_ppid)).collect();
        let mut cpu_ns = HashMap::with_capacity(raw.len());
        let mut procs = Vec::with_capacity(raw.len());
        for (pid, info) in raw {
            let (b, t) = (&info.pbsd, &info.ptinfo);
            let start_us = b.pbi_start_tvsec * 1_000_000 + b.pbi_start_tvusec;
            let key = (pid, start_us);
            let ns = (t.pti_total_user + t.pti_total_system) * self.timebase.0 / self.timebase.1;
            let cpu = cpu_percent(ns, self.cpu_ns.get(&key).copied(), elapsed);
            cpu_ns.insert(key, ns);
            let fixed = self.fixed.entry(key).or_insert_with(|| read_fixed(pid, b));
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
                cwd: crate::pane::process_cwd(pid).filter(|c| c.as_os_str() != "/"),
                ancestors,
                cpu,
                mem: mac::footprint(pid).unwrap_or(t.pti_resident_size),
                started: SystemTime::UNIX_EPOCH + Duration::from_micros(start_us),
                suspended: b.pbi_status == libc::SSTOP,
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
        let ticks = ffi::proc::cpu_ticks();
        let cpu = match (self.ticks, ticks) {
            (Some(a), Some(b)) => {
                let d: Vec<u64> = (0..4).map(|i| b[i].wrapping_sub(a[i]) as u64).collect();
                let busy = d[libc::CPU_STATE_USER as usize]
                    + d[libc::CPU_STATE_SYSTEM as usize]
                    + d[libc::CPU_STATE_NICE as usize];
                let total = busy + d[libc::CPU_STATE_IDLE as usize];
                if total > 0 {
                    busy as f32 / total as f32 * 100.0
                } else {
                    0.0
                }
            },
            _ => 0.0,
        };
        self.ticks = ticks.or(self.ticks);
        let (mem_used, mem_total) = mac::memory();
        let pressure = match mac::sysctl_int("kern.memorystatus_vm_pressure_level") {
            Some(4) => Pressure::Critical,
            Some(2) => Pressure::Warn,
            _ => Pressure::Normal,
        };
        System { cpu, mem_used, mem_total, pressure }
    }
}

fn read_fixed(pid: u32, b: &libc::proc_bsdinfo) -> Fixed {
    let args = crate::ports::process_args(pid);
    let path = crate::ports::process_path(pid).unwrap_or_default();
    let comm = mac::cstr(&b.pbi_name).filter(|s| !s.is_empty()).or_else(|| mac::cstr(&b.pbi_comm)).unwrap_or_default();
    let name = display_name(&args, &path, &comm);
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
    let base =
        |s: &str| s.trim_end_matches('/').rsplit('/').next().unwrap_or(s).trim_start_matches('-').trim().to_string();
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

mod mac {
    pub(super) fn all_pids() -> Vec<u32> {
        ffi::proc::all_pids()
    }

    /// `PROC_PIDTASKALLINFO`: el proceso (padre, usuario, estado, arranque) y su tarea (tiempo de
    /// CPU, hilos, memoria residente) en una sola llamada.
    pub(super) fn task_info(pid: u32) -> Option<ffi::proc::TaskAllInfo> {
        ffi::proc::task_all_info(pid as i32)
    }

    pub(super) fn bsd_info(pid: u32) -> Option<ffi::proc::BsdInfo> {
        ffi::proc::bsd_info(pid as i32)
    }

    /// Huella física (`ri_phys_footprint`): la memoria que el Monitor de Actividad le atribuye.
    pub(super) fn footprint(pid: u32) -> Option<u64> {
        ffi::proc::footprint(pid as i32)
    }

    /// Memoria usada y total, como el Monitor de Actividad: la de las apps (anónima menos la
    /// purgable), la fija del kernel y la comprimida.
    pub(super) fn memory() -> (u64, u64) {
        static TOTAL: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let total = *TOTAL.get_or_init(|| ffi::proc::sysctl_u64("hw.memsize").unwrap_or(0));
        let Some(vm) = ffi::proc::vm_stats() else { return (0, total) };
        let page = rustix::param::page_size() as u64;
        let app = (vm.internal_page_count as u64).saturating_sub(vm.purgeable_count as u64);
        let used = (app + vm.wire_count as u64 + vm.compressor_page_count as u64) * page;
        (used.min(total.max(used)), total)
    }

    pub(super) fn sysctl_int(name: &str) -> Option<i32> {
        ffi::proc::sysctl_i32(name)
    }

    pub(super) fn cstr(b: &[libc::c_char]) -> Option<String> {
        let bytes: Vec<u8> = b.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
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
        assert!(protected(me));
        assert_eq!(me.cpu, 0.0);
        let snap = s.read();
        let me = snap.procs.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(me.cpu > 0.0, "cpu {}", me.cpu);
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
        let Ok(mut child) = std::process::Command::new("sleep").arg("30").spawn() else { return };
        let pid = child.id();
        assert!(alive(pid));
        assert!(stop(pid, false));
        // Hasta que el padre lo recoge es un zombi: ya no cuenta como vivo.
        let until = Instant::now() + Duration::from_secs(2);
        while alive(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(pid));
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
