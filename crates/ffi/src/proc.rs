//! Procesos y máquina: libproc, `sysctl` y Mach. Lo que `rustix` no tiene.

use std::ffi::{c_int, c_void, CStr, CString};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

pub use libc::{proc_bsdinfo as BsdInfo, proc_taskallinfo as TaskAllInfo, vm_statistics64 as VmStats};

/// Lee una lista de pids con una función de libproc que devuelve cuántos ha escrito. Si la
/// lista llena el búfer, se repite con uno mayor (hasta `max`).
fn pid_list(start: usize, max: usize, list: impl Fn(*mut c_void, c_int) -> c_int) -> Vec<i32> {
    let mut buf = vec![0 as libc::pid_t; start.max(1)];
    loop {
        let bytes = (buf.len() * std::mem::size_of::<libc::pid_t>()) as c_int;
        let n = list(buf.as_mut_ptr().cast(), bytes);
        if n <= 0 {
            return Vec::new();
        }
        let n = n as usize;
        if n < buf.len() || buf.len() >= max {
            buf.truncate(n.min(buf.len()));
            buf.retain(|&p| p > 0);
            return buf;
        }
        buf.resize((buf.len() * 4).min(max), 0);
    }
}

/// Todos los procesos de la máquina.
pub fn all_pids() -> Vec<u32> {
    // SAFETY: con búfer nulo y tamaño 0 solo cuenta.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    // SAFETY: `buf` tiene `bytes` bytes.
    let pids = pid_list(n as usize + 64, 1 << 20, |buf, bytes| unsafe { libc::proc_listallpids(buf, bytes) });
    pids.into_iter().map(|p| p as u32).collect()
}

/// Hijos directos del proceso.
pub fn children(pid: u32) -> Vec<u32> {
    // SAFETY: `buf` tiene `bytes` bytes.
    let pids = pid_list(256, 16384, |buf, bytes| unsafe { libc::proc_listchildpids(pid as libc::pid_t, buf, bytes) });
    pids.into_iter().map(|p| p as u32).collect()
}

/// Procesos del grupo `pgid` (como mucho 256).
pub fn group(pgid: i32) -> Vec<i32> {
    // SAFETY: `buf` tiene `bytes` bytes.
    pid_list(256, 256, |buf, bytes| unsafe { libc::proc_listpgrppids(pgid, buf, bytes) })
}

/// Ruta del ejecutable del proceso.
pub fn path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` tiene el tamaño que se le dice.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..(n as usize).min(buf.len())]).into_owned())
}

/// Una estructura de `proc_pidinfo` (`flavor`), si el núcleo la rellena entera.
///
/// # Safety
/// `T` es la estructura de C que corresponde a `flavor`, sin punteros ni referencias.
unsafe fn pid_info<T>(pid: i32, flavor: c_int) -> Option<T> {
    let size = std::mem::size_of::<T>() as c_int;
    let mut info = std::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: `info` tiene `size` bytes; el que llama garantiza que `T` es la de `flavor`.
    let r = unsafe { libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast(), size) };
    // SAFETY: rellenada entera (y antes, a ceros: una estructura de C sin punteros vale así).
    (r == size).then(|| unsafe { info.assume_init() })
}

/// `PROC_PIDTBSDINFO`: padre, usuario, estado, nombre y arranque del proceso.
pub fn bsd_info(pid: i32) -> Option<BsdInfo> {
    // SAFETY: `proc_bsdinfo` es la estructura de `PROC_PIDTBSDINFO`.
    unsafe { pid_info(pid, libc::PROC_PIDTBSDINFO) }
}

/// `PROC_PIDCOALITIONINFO` (no está en `libc`): `proc_pidcoalitioninfo`, los ids de las
/// coaliciones del proceso (de recursos y de jetsam) y tres reservados.
const PROC_PIDCOALITIONINFO: c_int = 20;

/// Coalición (la de recursos) del proceso. macOS mete en la de una app todo lo que arranca desde
/// ella, aunque acabe colgando de `launchd` (`nohup`, `setsid`, demonios).
pub fn coalition(pid: i32) -> Option<u64> {
    // SAFETY: `[u64; 5]` tiene la forma de `proc_pidcoalitioninfo`: cinco `uint64_t`.
    let info: [u64; 5] = unsafe { pid_info(pid, PROC_PIDCOALITIONINFO) }?;
    (info[0] != 0).then_some(info[0])
}

/// `PROC_PIDTASKALLINFO`: el proceso y su tarea (tiempo de CPU, hilos, memoria) de una vez.
/// Falla con los procesos de otros usuarios.
pub fn task_all_info(pid: i32) -> Option<TaskAllInfo> {
    // SAFETY: `proc_taskallinfo` es la estructura de `PROC_PIDTASKALLINFO`.
    unsafe { pid_info(pid, libc::PROC_PIDTASKALLINFO) }
}

fn vnode_path(v: &libc::vnode_info_path) -> Option<PathBuf> {
    let path = &v.vip_path;
    // SAFETY: `vip_path` es una matriz de `c_char` dentro de `v`; se mira con su tamaño.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), std::mem::size_of_val(path)) };
    let s = CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()?;
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Carpeta de trabajo del proceso.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    // SAFETY: `proc_vnodepathinfo` es la estructura de `PROC_PIDVNODEPATHINFO`.
    let info: libc::proc_vnodepathinfo = unsafe { pid_info(pid, libc::PROC_PIDVNODEPATHINFO)? };
    vnode_path(&info.pvi_cdir)
}

/// Huella física (`ri_phys_footprint`): la memoria que el Monitor de Actividad le atribuye.
pub fn footprint(pid: i32) -> Option<u64> {
    let mut ru = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `rusage_info_v2` es la estructura que pide `RUSAGE_INFO_V2`.
    let r = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, ru.as_mut_ptr().cast()) };
    // SAFETY: rellenada por el núcleo (y antes, a ceros).
    (r == 0).then(|| unsafe { ru.assume_init() }.ri_phys_footprint)
}

/// `proc_fdtype` de los ficheros y carpetas (`PROX_FDTYPE_VNODE`) y de los sockets.
const PROX_FDTYPE_VNODE: u32 = 1;
const PROX_FDTYPE_SOCKET: u32 = 2;
/// `PROC_PIDFDVNODEPATHINFO` y `PROC_PIDFDSOCKETINFO`.
const PROC_PIDFDVNODEPATHINFO: c_int = 2;
const PROC_PIDFDSOCKETINFO: c_int = 3;
/// Tamaño de `struct socket_fdinfo` de `<sys/proc_info.h>` (en arm64 y x86_64).
pub const SOCKET_FDINFO_SIZE: usize = 792;

#[repr(C, align(8))]
struct SocketFdInfo([u8; SOCKET_FDINFO_SIZE]);

fn fds_of(pid: i32, kind: u32) -> Vec<i32> {
    // SAFETY: con búfer nulo solo dice cuánto hace falta.
    let need = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if need <= 0 {
        return Vec::new();
    }
    let fd_size = std::mem::size_of::<libc::proc_fdinfo>();
    let empty = libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 };
    let mut fds = vec![empty; need as usize / fd_size + 16];
    let bytes = (fds.len() * fd_size) as c_int;
    // SAFETY: `fds` tiene `bytes` bytes de `proc_fdinfo`, la estructura de `PROC_PIDLISTFDS`.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Vec::new();
    }
    fds.truncate((got as usize / fd_size).min(fds.len()));
    fds.iter().filter(|f| f.proc_fdtype == kind).map(|f| f.proc_fd).collect()
}

/// Los descriptores de socket del proceso.
pub fn socket_fds(pid: i32) -> Vec<i32> {
    fds_of(pid, PROX_FDTYPE_SOCKET)
}

#[repr(C)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: libc::off_t,
    fi_type: i32,
    fi_guardflags: u32,
}

#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: ProcFileInfo,
    pvip: libc::vnode_info_path,
}

/// Rutas de los ficheros y carpetas abiertos por el proceso (`PROX_FDTYPE_VNODE`).
pub fn open_files(pid: i32) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let size = std::mem::size_of::<VnodeFdInfoWithPath>() as c_int;
    for fd in fds_of(pid, PROX_FDTYPE_VNODE) {
        let mut info = std::mem::MaybeUninit::<VnodeFdInfoWithPath>::zeroed();
        // SAFETY: `VnodeFdInfoWithPath` tiene la distribución de `struct vnode_fdinfowithpath`
        // (`<sys/proc_info.h>`), la estructura de `PROC_PIDFDVNODEPATHINFO`.
        let r = unsafe { libc::proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, info.as_mut_ptr().cast(), size) };
        if r == size {
            // SAFETY: rellenada por el núcleo con `size` bytes.
            let info = unsafe { info.assume_init() };
            if let Some(p) = vnode_path(&info.pvip) {
                out.push(p);
            }
        }
    }
    out
}

/// `struct socket_fdinfo` del descriptor `fd` del proceso, en bytes (ver `SOCKET_FDINFO_SIZE`).
pub fn socket_info(pid: i32, fd: i32) -> Option<[u8; SOCKET_FDINFO_SIZE]> {
    let mut info = SocketFdInfo([0; SOCKET_FDINFO_SIZE]);
    // SAFETY: `info` tiene `SOCKET_FDINFO_SIZE` bytes, alineados como la estructura.
    let r = unsafe {
        libc::proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, info.0.as_mut_ptr().cast(), SOCKET_FDINFO_SIZE as c_int)
    };
    (r as usize == SOCKET_FDINFO_SIZE).then_some(info.0)
}

/// `sysctl` con una ruta numérica: escribe en `buf` y devuelve cuántos bytes ha usado.
fn sysctl_mib(mib: &mut [c_int], buf: &mut [u8]) -> Option<usize> {
    let mut size = buf.len();
    // SAFETY: `mib` y `buf` son nuestros y del tamaño que se le dice.
    let r = unsafe {
        libc::sysctl(mib.as_mut_ptr(), mib.len() as u32, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0)
    };
    (r == 0).then_some(size.min(buf.len()))
}

/// Tamaño máximo de los argumentos de un proceso (`KERN_ARGMAX`, lo que pide `KERN_PROCARGS2`).
pub fn arg_max() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        let mut buf = [0u8; 4];
        match sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_ARGMAX], &mut buf) {
            Some(4) => (i32::from_ne_bytes(buf) as usize).max(1),
            _ => 1 << 20,
        }
    })
}

/// `KERN_PROCARGS2` del proceso, en bruto (como mucho `max` bytes): argc (i32), la ruta del
/// ejecutable, ceros de relleno y los argumentos separados por ceros (y después el entorno).
pub fn args(pid: i32, max: usize) -> Option<Vec<u8>> {
    // Primero con un buffer pequeño: casi todos los procesos caben en 16 KB, evitando reservar
    // `ARG_MAX` (1 MB) en el hilo principal por cada PID.
    let small = max.min(16 * 1024);
    let mut buf = vec![0u8; small];
    if let Some(n) = sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_PROCARGS2, pid], &mut buf) {
        buf.truncate(n);
        return Some(buf);
    }
    if small >= max {
        return None;
    }
    // Reservada a ceros: el sistema no da memoria real hasta que el núcleo escribe en ella.
    let mut buf = vec![0u8; max];
    let n = sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_PROCARGS2, pid], &mut buf)?;
    buf.truncate(n);
    Some(buf)
}

/// Un `sysctl` por nombre de `N` bytes.
fn sysctl_bytes<const N: usize>(name: &str) -> Option<[u8; N]> {
    let name = CString::new(name).ok()?;
    let mut v = [0u8; N];
    let mut size = N;
    // SAFETY: `v` tiene el tamaño que se le dice.
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), v.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    (r == 0 && size == N).then_some(v)
}

pub fn sysctl_i32(name: &str) -> Option<i32> {
    sysctl_bytes(name).map(i32::from_ne_bytes)
}

pub fn sysctl_u64(name: &str) -> Option<u64> {
    sysctl_bytes(name).map(u64::from_ne_bytes)
}

/// `mach_timebase_info`: numerador y denominador para pasar ticks de `mach_absolute_time` (en
/// los que van los tiempos de CPU de `TaskAllInfo`) a nanosegundos.
pub fn timebase() -> (u32, u32) {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    // Las de `libc` están marcadas como obsoletas (remiten al crate `mach2`).
    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
    }
    let mut tb = Timebase { numer: 1, denom: 1 };
    // SAFETY: rellena la estructura que se le pasa.
    unsafe { mach_timebase_info(&mut tb) };
    (tb.numer.max(1), tb.denom.max(1))
}

/// El puerto del host, pedido una vez para todas las lecturas.
fn host() -> libc::mach_port_t {
    extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // SAFETY: sin argumentos.
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

/// Ticks de CPU de toda la máquina (`HOST_CPU_LOAD_INFO`): usuario, sistema, inactivo y nice.
pub fn cpu_ticks() -> Option<[u32; 4]> {
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; 4] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `host_cpu_load_info` con su tamaño en `natural_t`.
    let r = unsafe {
        libc::host_statistics(
            host(),
            libc::HOST_CPU_LOAD_INFO,
            (&mut info as *mut libc::host_cpu_load_info).cast(),
            &mut count,
        )
    };
    (r == libc::KERN_SUCCESS).then_some(info.cpu_ticks)
}

/// Estadísticas de la memoria virtual (`HOST_VM_INFO64`).
pub fn vm_stats() -> Option<VmStats> {
    let mut vm = std::mem::MaybeUninit::<VmStats>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `vm_statistics64` con su tamaño en `natural_t`.
    let r = unsafe { libc::host_statistics64(host(), libc::HOST_VM_INFO64, vm.as_mut_ptr().cast(), &mut count) };
    // SAFETY: rellenada por el núcleo (y antes, a ceros).
    (r == libc::KERN_SUCCESS).then(|| unsafe { vm.assume_init() })
}

/// La shell de tu usuario según el directorio de usuarios (`getpwuid`).
pub fn login_shell() -> Option<String> {
    let mut pw = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `getpwuid_r` escribe en `pw` y en `buf` (con su tamaño) y deja en `out` `pw` o nulo.
    let r = unsafe { libc::getpwuid_r(libc::getuid(), pw.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut out) };
    if r != 0 || out.is_null() {
        return None;
    }
    // SAFETY: `out` apunta a `pw`, rellenada; sus cadenas apuntan dentro de `buf`, que sigue vivo.
    let shell = unsafe { (*out).pw_shell };
    // SAFETY: cadena de C terminada en nulo dentro de `buf`.
    (!shell.is_null()).then(|| unsafe { CStr::from_ptr(shell) }.to_str().ok().map(str::to_string)).flatten()
}

/// La carpeta temporal de tu usuario (`_CS_DARWIN_USER_TEMP_DIR`, la de `TMPDIR`), preguntada al
/// sistema.
pub fn user_temp_dir() -> Option<PathBuf> {
    let mut buf = [0u8; 1024];
    // SAFETY: `confstr` escribe como mucho `len` bytes, con el nulo final.
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    (1..=buf.len()).contains(&n).then(|| PathBuf::from(String::from_utf8_lossy(&buf[..n - 1]).into_owned()))
}

/// Usuario y pid de quien está al otro lado de un socket de Unix.
pub fn peer(fd: BorrowedFd<'_>) -> Option<(u32, u32)> {
    let fd = fd.as_raw_fd();
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: un socket abierto (lo garantiza `BorrowedFd`) y variables donde escribir.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 {
        return None;
    }
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `LOCAL_PEERPID` escribe un `pid_t`.
    let r = unsafe {
        libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&mut pid as *mut libc::pid_t).cast(), &mut len)
    };
    (r == 0 && pid > 0).then_some((uid, pid as u32))
}

/// Lo que lance `cmd` irá con la prioridad de segundo plano de macOS (CPU, disco y red al mínimo)
/// y, por si sus hijos no la heredan, con `nice` (si se da).
pub fn background(cmd: &mut Command, nice: Option<i32>) {
    // SAFETY: después del fork solo se llama a `setpriority`, que se puede llamar ahí.
    unsafe {
        cmd.pre_exec(move || {
            libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG);
            if let Some(n) = nice {
                libc::setpriority(libc::PRIO_PROCESS, 0, n);
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_our_own_process() {
        let me = std::process::id();
        assert!(all_pids().contains(&me));
        let info = bsd_info(me as i32).unwrap();
        assert_eq!(info.pbi_pid, me);
        assert!(task_all_info(me as i32).is_some());
        assert!(footprint(me as i32).unwrap() > 0);
        assert_eq!(cwd(me as i32), std::env::current_dir().ok());
        assert!(path(me as i32).is_some_and(|p| p.starts_with('/')));
        let raw = args(me as i32, arg_max()).unwrap();
        assert!(i32::from_ne_bytes(raw[..4].try_into().unwrap()) >= 1);
        assert!(children(std::os::unix::process::parent_id()).contains(&me));
        // El test va en la coalición de quien lo lanza (la terminal, cargo).
        let parent = std::os::unix::process::parent_id() as i32;
        assert!(coalition(me as i32).is_some_and(|c| Some(c) == coalition(parent)));
        assert!(sysctl_u64("hw.memsize").unwrap() > 0);
        assert!(cpu_ticks().is_some() && vm_stats().is_some());
        assert!(login_shell().is_some_and(|s| s.starts_with('/')));
        assert!(user_temp_dir().is_some_and(|d| d.is_dir()));
        let (n, d) = timebase();
        assert!(n > 0 && d > 0);
    }

    #[test]
    fn knows_who_is_on_the_other_side_of_a_socket() {
        use std::os::fd::AsFd;
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let me = std::process::id();
        assert_eq!(peer(a.as_fd()).map(|(_, pid)| pid), Some(me));
    }

    #[test]
    fn lists_our_own_open_files() {
        let path = std::env::temp_dir().join(format!("midterm-ffi-open-{}.tmp", std::process::id()));
        let _f = std::fs::File::create(&path).unwrap();
        let canon = std::fs::canonicalize(&path).unwrap();
        let files = open_files(std::process::id() as i32);
        let _ = std::fs::remove_file(&path);
        assert!(files.iter().any(|p| p == &canon || p == &path));
    }
}
