//! Procesos y máquina, con la misma interfaz en todos los sistemas.
//!
//! Aquí van los tipos comunes y lo que es igual en todos (`login_shell`). Cada sistema tiene su
//! versión en `proc/<sistema>.rs` y solo se compila la suya: en macOS, libproc, `sysctl` y Mach;
//! en Linux, `/proc`. Una función nueva se añade en todas las versiones con la misma firma (lo
//! que solo tenga sentido en un sistema, como `coalition` en macOS, se queda en el suyo).

#[cfg(unix)]
use std::ffi::CStr;
use std::net::IpAddr;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
pub fn current_uid() -> u32 {
    // SAFETY: sin argumentos.
    unsafe { libc::getuid() }
}

/// En un espacio de nombres de PID el líder del grupo puede estar fuera y el
/// núcleo devuelve 0. No se puede representar con `rustix::process::Pid`.
#[cfg(unix)]
pub fn current_group() -> i32 {
    // SAFETY: sin argumentos.
    unsafe { libc::getpgrp() }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

/// Lo básico de un proceso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub ppid: u32,
    pub uid: u32,
    /// El nombre que le da el núcleo, que puede ir cortado (16 letras en Linux, 32 en macOS).
    pub name: String,
    /// Cuándo arrancó, en microsegundos desde 1970. Con el pid identifica al proceso: los pids se
    /// reutilizan.
    pub start_us: u64,
    /// Ya ha terminado y espera a que su padre lo recoja.
    pub zombie: bool,
    /// Parado (⌃Z, `SIGSTOP`).
    pub stopped: bool,
}

/// El proceso y lo que gasta.
#[derive(Clone, Debug)]
pub struct Task {
    pub info: Info,
    /// Tiempo de CPU (usuario y sistema), en nanosegundos.
    pub cpu_ns: u64,
    /// Memoria residente, en bytes.
    pub resident: u64,
}

/// Con qué se lanzó un proceso.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// El ejecutable: la ruta con la que se lanzó (macOS) o el binario que corre (Linux).
    pub exec: String,
    pub argv: Vec<String>,
}

/// Un socket TCP en `LISTEN`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    /// La dirección local tal cual (`0.0.0.0` o `::` si escucha en todas).
    pub addr: IpAddr,
    /// En IPv6: si acepta también conexiones IPv4.
    pub dual: bool,
}

/// Tiempo de CPU de toda la máquina desde el arranque, ocupada e inactiva, en las unidades del
/// sistema: solo sirven las diferencias entre dos lecturas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub idle: u64,
}

/// Memoria de la máquina, en bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
}

/// Lo justa que va la memoria.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

/// La shell de tu usuario según el directorio de usuarios (`getpwuid`).
#[cfg(unix)]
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

/// Si sigue en marcha el proceso `pid` (también si es de otro usuario).
#[cfg(unix)]
pub fn is_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    if pid <= 0 {
        return false;
    }
    // SAFETY: la señal 0 no se envía: kill solo comprueba si el proceso existe.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Si el usuario puede escribir en `path` (crear, renombrar o borrar dentro si es una carpeta).
#[cfg(unix)]
pub fn is_writable(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: `path` es una cadena terminada en nulo que vive durante la llamada; `access` solo la lee.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Pruebas comunes: cada sistema tiene que dar lo mismo de su propio proceso.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_our_own_process() {
        let me = std::process::id();
        assert!(is_alive(me));
        assert!(!is_alive(0));
        #[cfg(unix)]
        let parent = std::os::unix::process::parent_id();
        assert!(all_pids().contains(&me));
        let info = info(me as i32).unwrap();
        #[cfg(unix)]
        assert_eq!(info.ppid, parent);
        assert_eq!(info.uid, current_uid());
        assert!(!info.zombie && !info.stopped && !info.name.is_empty());
        let now_us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
        assert!(info.start_us > 0 && info.start_us <= now_us + 1_000_000, "{} vs {now_us}", info.start_us);
        let task = task(me as i32).unwrap();
        assert_eq!(task.info, info);
        assert!(task.resident > 0);
        assert!(footprint(me as i32).unwrap() > 0);
        #[cfg(unix)]
        assert_eq!(cwd(me as i32), std::env::current_dir().ok());
        assert!(path(me as i32).is_some_and(|p| std::path::Path::new(&p).is_absolute()));
        let args = args(me as i32).unwrap();
        assert!(std::path::Path::new(&args.exec).is_absolute() && !args.argv.is_empty());
        assert!(children(info.ppid).contains(&me));
        #[cfg(unix)]
        {
            assert!(group(current_group()).contains(&(me as i32)));
        }
        assert!(cpu_times().is_some_and(|c| c.busy + c.idle > 0));
        assert!(memory().is_some_and(|m| m.total > 0 && m.used <= m.total));
        let _ = pressure();
        #[cfg(unix)]
        assert!(login_shell().is_some_and(|s| s.starts_with('/')));
    }

    #[test]
    #[cfg(unix)]
    fn knows_who_is_on_the_other_side_of_a_socket() {
        use std::os::fd::AsFd;
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let me = std::process::id();
        assert_eq!(peer(a.as_fd()), Some((current_uid(), me)));
    }

    #[test]
    #[cfg(unix)]
    fn lists_our_own_open_files() {
        let path = std::env::temp_dir().join(format!("midterm-ffi-open-{}.tmp", std::process::id()));
        let _f = std::fs::File::create(&path).unwrap();
        let canon = std::fs::canonicalize(&path).unwrap();
        let files = open_files(std::process::id() as i32);
        let _ = std::fs::remove_file(&path);
        assert!(files.iter().any(|p| p == &canon || p == &path));
    }

    #[test]
    fn finds_our_own_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let found = listening(std::process::id() as i32);
        let ours = found.iter().find(|s| s.port == port).expect("listener");
        assert_eq!(ours.addr, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        drop(l);
    }

    #[test]
    fn background_children_still_run() {
        #[cfg(unix)]
        let mut cmd = std::process::Command::new("true");
        #[cfg(windows)]
        let mut cmd = std::process::Command::new("cmd.exe");
        #[cfg(windows)]
        cmd.args(["/d", "/c", "exit 0"]);
        background(&mut cmd, Some(10));
        let status = cmd.status().unwrap();
        assert!(status.success(), "{status:?}");
    }
}
