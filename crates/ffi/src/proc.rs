//! Processes and machine metrics, with the same interface across all platforms.
//!
//! Common types and shared Unix helpers (`login_shell`) live here. Each platform has its own
//! implementation in `proc/<os>.rs` and only its module is compiled: libproc, `sysctl`, and Mach
//! on macOS; `/proc` on Linux. Any new function should be added across all implementations with
//! the same signature (OS-specific items, such as `coalition` on macOS, stay in their own module).

#[cfg(unix)]
use std::ffi::CStr;
use std::net::IpAddr;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
pub fn current_uid() -> u32 {
    // SAFETY: takes no arguments.
    unsafe { libc::getuid() }
}

/// In a PID namespace the process group leader may be outside, causing the
/// kernel to return 0. This cannot be represented with `rustix::process::Pid`.
#[cfg(unix)]
pub fn current_group() -> i32 {
    // SAFETY: takes no arguments.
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

/// Basic process information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub ppid: u32,
    pub uid: u32,
    /// Kernel-assigned process name, which may be truncated (16 chars on Linux, 32 on macOS).
    pub name: String,
    /// Start time in microseconds since the Unix epoch. Combined with the PID, this uniquely
    /// identifies the process since PIDs are reused.
    pub start_us: u64,
    /// Process has exited and is waiting to be reaped by its parent.
    pub zombie: bool,
    /// Process is stopped (⌃Z, `SIGSTOP`).
    pub stopped: bool,
}

/// Process info along with its resource usage.
#[derive(Clone, Debug)]
pub struct Task {
    pub info: Info,
    /// CPU time (user + system), in nanoseconds.
    pub cpu_ns: u64,
    /// Resident memory, in bytes.
    pub resident: u64,
}

/// Launch executable and arguments of a process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// Executable path: the launch path (macOS) or the running binary (Linux).
    pub exec: String,
    pub argv: Vec<String>,
}

/// A TCP socket in the `LISTEN` state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    /// Raw local bind address (`0.0.0.0` or `::` when listening on all interfaces).
    pub addr: IpAddr,
    /// For IPv6: whether the socket also accepts IPv4 connections.
    pub dual: bool,
}

/// System-wide CPU time since boot (busy and idle) in OS-native units;
/// only deltas between two readings are meaningful.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub idle: u64,
}

/// System memory, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
}

/// System memory pressure level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

/// The current user's login shell from the user database (`getpwuid`).
#[cfg(unix)]
pub fn login_shell() -> Option<String> {
    let mut pw = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `getpwuid_r` writes into `pw` and `buf` (bounded by `buf.len()`) and sets `out` to `pw` or null.
    let r = unsafe { libc::getpwuid_r(libc::getuid(), pw.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut out) };
    if r != 0 || out.is_null() {
        return None;
    }
    // SAFETY: `out` points to the initialized `pw`; its strings live inside `buf`, which is still alive.
    let shell = unsafe { (*out).pw_shell };
    // SAFETY: null-terminated C string inside `buf`.
    (!shell.is_null()).then(|| unsafe { CStr::from_ptr(shell) }.to_str().ok().map(str::to_string)).flatten()
}

/// Whether process `pid` is still running (including processes owned by other users).
#[cfg(unix)]
pub fn is_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 is not delivered; `kill` only checks whether the process exists.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether the current user can write to `path` (create, rename, or delete entries if it is a directory).
#[cfg(unix)]
pub fn is_writable(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: `path` is a null-terminated string alive for the call; `access` only reads it.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Common tests: every platform must report consistent data for its own process.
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
}
