//! Linux processes and machine metrics: everything is read from `/proc` files (no `unsafe`
//! except in `background`, which requires `pre_exec`).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::BorrowedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use super::{Args, CpuTimes, Info, Listener, Memory, Pressure, Task};

fn proc_path(pid: impl std::fmt::Display, rest: &str) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/{rest}"))
}

/// PIDs in `/proc` (directories with numeric names).
fn pids() -> impl Iterator<Item = u32> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()))
}

/// All processes on the machine.
pub fn all_pids() -> Vec<u32> {
    pids().collect()
}

/// Fields used from `/proc/<pid>/stat`.
#[derive(Debug, PartialEq, Eq)]
struct Stat {
    comm: String,
    state: char,
    ppid: u32,
    pgrp: i32,
    /// CPU time in clock ticks (`clock_ticks_per_second`).
    utime: u64,
    stime: u64,
    /// Start time in ticks since system boot.
    starttime: u64,
    /// Resident memory, in pages.
    rss: u64,
}

/// `pid (comm) state ppid pgrp …`: `comm` may contain spaces and parentheses, so split at the
/// last `)`.
fn parse_stat(s: &str) -> Option<Stat> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let comm = s.get(open + 1..close)?.to_string();
    let f: Vec<&str> = s.get(close + 1..)?.split_whitespace().collect();
    // `f[0]` is field 3 in `proc(5)` (state), so field `n` is at `f[n - 3]`.
    let num = |n: usize| f.get(n - 3).and_then(|v| v.parse::<u64>().ok());
    Some(Stat {
        comm,
        state: f.first()?.chars().next()?,
        ppid: num(4)? as u32,
        pgrp: f.get(2)?.parse().ok()?,
        utime: num(14)?,
        stime: num(15)?,
        starttime: num(22)?,
        rss: num(24)?,
    })
}

fn stat(pid: impl std::fmt::Display) -> Option<Stat> {
    parse_stat(&std::fs::read_to_string(proc_path(pid, "stat")).ok()?)
}

fn ticks() -> u64 {
    rustix::param::clock_ticks_per_second().max(1)
}

/// System boot time (`btime` from `/proc/stat`), in seconds since the Unix epoch.
fn boot_time() -> u64 {
    static BOOT: OnceLock<u64> = OnceLock::new();
    *BOOT.get_or_init(|| {
        let s = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        s.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok()).unwrap_or(0)
    })
}

fn to_info(pid: impl std::fmt::Display, st: &Stat) -> Option<Info> {
    // The owner of the process directory is its user (effective UID, in fact).
    let uid = std::fs::metadata(proc_path(pid, "")).ok()?.uid();
    let hz = ticks();
    Some(Info {
        ppid: st.ppid,
        uid,
        name: st.comm.clone(),
        start_us: boot_time() * 1_000_000 + st.starttime * 1_000_000 / hz,
        zombie: matches!(st.state, 'Z' | 'X'),
        stopped: matches!(st.state, 'T' | 't'),
    })
}

/// Parent PID, user, state, name, and start time of the process.
pub fn info(pid: i32) -> Option<Info> {
    to_info(pid, &stat(pid)?)
}

/// Process info, CPU time, and resident memory.
pub fn task(pid: i32) -> Option<Task> {
    let st = stat(pid)?;
    let info = to_info(pid, &st)?;
    Some(Task {
        info,
        cpu_ns: (((u128::from(st.utime) + u128::from(st.stime)) * 1_000_000_000) / u128::from(ticks())) as u64,
        resident: st.rss * rustix::param::page_size() as u64,
    })
}

/// Direct children of the process: read from each thread's `task/<tid>/children`, falling back to
/// scanning parent PIDs if the kernel does not provide it (`CONFIG_PROC_CHILDREN`).
pub fn children(pid: u32) -> Vec<u32> {
    let tasks = std::fs::read_dir(proc_path(pid, "task"));
    let mut out = Vec::new();
    let mut found = false;
    for t in tasks.into_iter().flatten().flatten() {
        if let Ok(s) = std::fs::read_to_string(t.path().join("children")) {
            found = true;
            out.extend(s.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
        }
    }
    if !found {
        out = pids().filter(|&p| stat(p).is_some_and(|s| s.ppid == pid)).collect();
    }
    out
}

/// Processes in process group `pgid` (at most 256).
pub fn group(pgid: i32) -> Vec<i32> {
    pids().filter(|&p| stat(p).is_some_and(|s| s.pgrp == pgid)).map(|p| p as i32).take(256).collect()
}

/// A `/proc` symlink target path, stripping the `" (deleted)"` suffix added when unlinked.
fn link(path: &Path) -> Option<PathBuf> {
    let target = std::fs::read_link(path).ok()?;
    let s = target.to_str()?;
    Some(PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(s)))
}

/// Path to the process executable.
pub fn path(pid: i32) -> Option<String> {
    link(&proc_path(pid, "exe")).map(|p| p.to_string_lossy().into_owned())
}

/// Current working directory of the process.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(proc_path(pid, "cwd")).ok()
}

/// Value in kB from a `/proc/<pid>/status` or `/proc/meminfo` line (`"Name:  1234 kB"`).
fn kb(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with(':')))?;
    line[key.len() + 1..].split_whitespace().next()?.parse().ok()
}

/// Private memory footprint of the process: anonymous RAM plus swap, the closest equivalent to
/// macOS's physical footprint (excluding shared libraries).
pub fn footprint(pid: i32) -> Option<u64> {
    let s = std::fs::read_to_string(proc_path(pid, "status")).ok()?;
    let anon = kb(&s, "RssAnon")?;
    Some((anon + kb(&s, "VmSwap").unwrap_or(0)) * 1024)
}

/// Paths of files and directories opened by the process.
pub fn open_files(pid: i32) -> Vec<PathBuf> {
    let fds = std::fs::read_dir(proc_path(pid, "fd"));
    let links = fds.into_iter().flatten().flatten().filter_map(|e| link(&e.path()));
    links.filter(|p| p.is_absolute()).collect()
}

/// Socket inodes of the process (`socket:[123]` in `fd/`).
fn socket_inodes(pid: i32) -> HashSet<u64> {
    let fds = std::fs::read_dir(proc_path(pid, "fd"));
    let links = fds.into_iter().flatten().flatten().filter_map(|e| std::fs::read_link(e.path()).ok());
    let inode = |l: PathBuf| l.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok();
    links.filter_map(inode).collect()
}

/// A `/proc/net/tcp` or `tcp6` row in `LISTEN` (state `0A`): its inode and listener info.
fn parse_tcp_line(line: &str, dual: bool) -> Option<(u64, Listener)> {
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.get(3) != Some(&"0A") {
        return None;
    }
    let (addr, port) = f.get(1)?.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let inode = f.get(9)?.parse().ok()?;
    // Each 8-hex-digit group is a `u32` holding address bytes in host byte order.
    let mut bytes = Vec::with_capacity(16);
    for i in (0..addr.len()).step_by(8) {
        bytes.extend(u32::from_str_radix(addr.get(i..i + 8)?, 16).ok()?.to_ne_bytes());
    }
    let addr = match bytes.len() {
        4 => IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3])),
        16 => IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => return None,
    };
    (port != 0).then_some((inode, Listener { port, addr, dual: addr.is_ipv6() && dual }))
}

/// Listening TCP sockets of the process: its socket inodes matched against its network tables.
pub fn listening(pid: i32) -> Vec<Listener> {
    let inodes = socket_inodes(pid);
    if inodes.is_empty() {
        return Vec::new();
    }
    // An IPv6 socket on `::` also accepts IPv4 unless `bindv6only` is set (or `IPV6_V6ONLY`,
    // which `/proc` does not expose).
    let v6only = std::fs::read_to_string("/proc/sys/net/ipv6/bindv6only").is_ok_and(|s| s.trim() == "1");
    let mut out = Vec::new();
    for table in ["net/tcp", "net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(proc_path(pid, table)) else { continue };
        for (inode, l) in text.lines().skip(1).filter_map(|line| parse_tcp_line(line, !v6only)) {
            if inodes.contains(&inode) && !out.contains(&l) {
                out.push(l);
            }
        }
    }
    out
}

/// Launch details of the process: the running binary and `argv` (from `cmdline`).
pub fn args(pid: i32) -> Option<Args> {
    let raw = std::fs::read(proc_path(pid, "cmdline")).ok()?;
    let argv: Vec<String> = raw
        .strip_suffix(&[0])
        .unwrap_or(&raw)
        .split(|&c| c == 0)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    // Kernel threads and zombies have an empty cmdline.
    if raw.is_empty() {
        return None;
    }
    let exec = path(pid).or_else(|| argv.first().cloned()).unwrap_or_default();
    Some(Args { exec, argv })
}

/// First line of `/proc/stat`: system-wide CPU ticks.
fn parse_cpu_line(s: &str) -> Option<CpuTimes> {
    let line = s.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    // user nice system idle iowait irq softirq steal (guest and guest_nice are already included in user and nice).
    let at = |i: usize| v.get(i).copied().unwrap_or(0);
    (v.len() >= 4).then(|| CpuTimes { busy: at(0) + at(1) + at(2) + at(5) + at(6) + at(7), idle: at(3) + at(4) })
}

pub fn cpu_times() -> Option<CpuTimes> {
    parse_cpu_line(&std::fs::read_to_string("/proc/stat").ok()?)
}

fn parse_meminfo(s: &str) -> Option<Memory> {
    let total = kb(s, "MemTotal")? * 1024;
    let available = kb(s, "MemAvailable")? * 1024;
    Some(Memory { used: total.saturating_sub(available), total })
}

/// Used memory (non-available memory, `MemTotal - MemAvailable`) and total memory.
pub fn memory() -> Option<Memory> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// Based on remaining available memory: under 10% is Warn, under 5% is Critical.
pub fn pressure() -> Pressure {
    match memory() {
        Some(m) if m.total > 0 && (m.total - m.used) * 20 < m.total => Pressure::Critical,
        Some(m) if m.total > 0 && (m.total - m.used) * 10 < m.total => Pressure::Warn,
        _ => Pressure::Normal,
    }
}

/// Current user's runtime directory for sockets, etc. (`XDG_RUNTIME_DIR`, owned by the user with mode 0700).
pub fn user_temp_dir() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    if !dir.is_absolute() {
        return None;
    }
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    let me = rustix::process::geteuid().as_raw();
    (!meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == me && meta.mode() & 0o077 == 0).then_some(dir)
}

/// User ID and PID of the peer on a Unix socket (`SO_PEERCRED`).
pub fn peer(fd: BorrowedFd<'_>) -> Option<(u32, u32)> {
    let cred = rustix::net::sockopt::socket_peercred(fd).ok()?;
    let pid = cred.pid.as_raw_pid();
    (pid > 0).then_some((cred.uid.as_raw(), pid as u32))
}

/// `IOPRIO_WHO_PROCESS` and idle I/O class (`IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT`).
const IOPRIO_WHO_PROCESS: libc::c_int = 1;
const IOPRIO_IDLE: libc::c_int = 3 << 13;

/// Runs `cmd` in the background: CPU only when idle (`SCHED_IDLE`), lowest disk priority
/// (idle I/O class), and optional `nice` value.
pub fn background(cmd: &mut Command, nice: Option<i32>) {
    // SAFETY: only async-signal-safe syscalls without allocations are called after fork.
    unsafe {
        cmd.pre_exec(move || {
            let param = libc::sched_param { sched_priority: 0 };
            libc::sched_setscheduler(0, libc::SCHED_IDLE, &param);
            libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_IDLE);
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
    fn parses_stat_with_odd_names() {
        let s =
            "4242 (a (b) c) S 1 4242 4242 0 -1 4194560 100 0 0 0 7 3 0 0 20 0 1 0 12345 1000 50 18446744073709551615";
        let st = parse_stat(s).unwrap();
        assert_eq!(st.comm, "a (b) c");
        assert_eq!((st.state, st.ppid, st.pgrp), ('S', 1, 4242));
        assert_eq!((st.utime, st.stime, st.starttime, st.rss), (7, 3, 12345, 50));
        assert_eq!(parse_stat("1 (x"), None);
    }

    #[test]
    fn parses_tcp_tables() {
        let v4 = "   0: 0100007F:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 98765 1 0";
        let (inode, l) = parse_tcp_line(v4, true).unwrap();
        assert_eq!(inode, 98765);
        assert_eq!(l, Listener { port: 3000, addr: IpAddr::V4(Ipv4Addr::LOCALHOST), dual: false });
        let any6 = "   1: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1 0";
        let (_, l) = parse_tcp_line(any6, true).unwrap();
        assert_eq!(l, Listener { port: 8080, addr: IpAddr::V6(Ipv6Addr::UNSPECIFIED), dual: true });
        let lo6 = "   2: 00000000000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 556 1 0";
        assert_eq!(parse_tcp_line(lo6, true).unwrap().1.addr, IpAddr::V6(Ipv6Addr::LOCALHOST));
        // An established connection (01) is not listening.
        let est = v4.replace(" 0A ", " 01 ");
        assert_eq!(parse_tcp_line(&est, true), None);
    }

    #[test]
    fn parses_cpu_and_memory() {
        let cpu = parse_cpu_line("cpu  10 2 3 100 5 1 1 0 0 0\ncpu0 1 1 1 1 1 1 1 1 0 0\n").unwrap();
        assert_eq!(cpu, CpuTimes { busy: 17, idle: 105 });
        let m = parse_meminfo("MemTotal:       16000 kB\nMemFree:  1000 kB\nMemAvailable:    4000 kB\n").unwrap();
        assert_eq!(m, Memory { used: 12000 * 1024, total: 16000 * 1024 });
        assert_eq!(kb("RssAnonX: 5 kB\nRssAnon:   7 kB\n", "RssAnon"), Some(7));
    }

    #[test]
    fn a_child_shows_up_with_its_arguments() {
        use std::io::{Read, Write};
        use std::process::Stdio;

        // The PID already exists during exec, when `/proc/<pid>/cmdline` may still be empty.
        // Wait for output from the child before reading it and keep it alive until stdin closes.
        let mut child =
            Command::new("/bin/cat").arg0("cat").arg("-").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"ok\n").unwrap();
        let mut ready = [0; 3];
        child.stdout.as_mut().unwrap().read_exact(&mut ready).unwrap();
        assert_eq!(&ready, b"ok\n");
        let pid = child.id();
        let me = std::process::id();
        let found = children(me).contains(&pid);
        let a = args(pid as i32);
        let parent = info(pid as i32).map(|i| i.ppid);
        assert!(child.wait().unwrap().success());
        assert!(found);
        let a = a.expect("argumentos de cat tras responder");
        assert_eq!(a.argv, ["cat", "-"]);
        assert_eq!(Path::new(&a.exec), std::fs::canonicalize("/bin/cat").unwrap());
        assert_eq!(parent, Some(me));
    }
}
