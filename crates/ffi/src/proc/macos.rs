//! macOS processes and machine metrics: libproc, `sysctl`, and Mach. Things `rustix` does not provide.

use std::ffi::{c_int, c_void, CStr, CString};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use super::{Args, CpuTimes, Info, Listener, Memory, Pressure, Task};

/// Reads a list of PIDs using a libproc function that returns how many entries were written.
/// If the list fills the buffer, retries with a larger buffer (up to `max`).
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

/// All processes on the machine.
pub fn all_pids() -> Vec<u32> {
    // SAFETY: passing a null buffer and size 0 only returns the count.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    // SAFETY: `buf` has `bytes` bytes.
    let pids = pid_list(n as usize + 64, 1 << 20, |buf, bytes| unsafe { libc::proc_listallpids(buf, bytes) });
    pids.into_iter().map(|p| p as u32).collect()
}

/// Direct children of the process.
pub fn children(pid: u32) -> Vec<u32> {
    // SAFETY: `buf` has `bytes` bytes.
    let pids = pid_list(256, 16384, |buf, bytes| unsafe { libc::proc_listchildpids(pid as libc::pid_t, buf, bytes) });
    pids.into_iter().map(|p| p as u32).collect()
}

/// Processes in process group `pgid` (at most 256).
pub fn group(pgid: i32) -> Vec<i32> {
    // SAFETY: `buf` has `bytes` bytes.
    pid_list(256, 256, |buf, bytes| unsafe { libc::proc_listpgrppids(pgid, buf, bytes) })
}

/// Path to the process executable.
pub fn path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` has the reported capacity.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..(n as usize).min(buf.len())]).into_owned())
}

/// Reads a `proc_pidinfo` struct for `flavor`, returning `Some` if the kernel fills it completely.
///
/// # Safety
/// `T` must be the C struct corresponding to `flavor`, containing no pointers or references.
unsafe fn pid_info<T>(pid: i32, flavor: c_int) -> Option<T> {
    let size = std::mem::size_of::<T>() as c_int;
    let mut info = std::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: `info` is `size` bytes; the caller guarantees `T` matches `flavor`.
    let r = unsafe { libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast(), size) };
    // SAFETY: fully populated by the kernel (and zero-initialized beforehand, valid for a pointer-free C struct).
    (r == size).then(|| unsafe { info.assume_init() })
}

fn cstr(b: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = b.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn to_info(b: &libc::proc_bsdinfo) -> Info {
    let name = Some(cstr(&b.pbi_name)).filter(|s| !s.is_empty()).unwrap_or_else(|| cstr(&b.pbi_comm));
    Info {
        ppid: b.pbi_ppid,
        uid: b.pbi_uid,
        name,
        start_us: b.pbi_start_tvsec * 1_000_000 + b.pbi_start_tvusec,
        zombie: b.pbi_status == libc::SZOMB,
        stopped: b.pbi_status == libc::SSTOP,
    }
}

/// `PROC_PIDTBSDINFO`: parent PID, user, state, name, and start time of the process.
pub fn info(pid: i32) -> Option<Info> {
    // SAFETY: `proc_bsdinfo` is the struct for `PROC_PIDTBSDINFO`.
    let b: libc::proc_bsdinfo = unsafe { pid_info(pid, libc::PROC_PIDTBSDINFO) }?;
    Some(to_info(&b))
}

/// `PROC_PIDCOALITIONINFO` (not in `libc`): `proc_pidcoalitioninfo`, holding the process's
/// coalition IDs (resource and jetsam) plus three reserved fields.
const PROC_PIDCOALITIONINFO: c_int = 20;

/// Resource coalition ID of the process. macOS groups everything launched from an app into its
/// coalition, even if reparented to `launchd` (`nohup`, `setsid`, daemons). macOS-only.
pub fn coalition(pid: i32) -> Option<u64> {
    // SAFETY: `[u64; 5]` matches the layout of `proc_pidcoalitioninfo` (five `uint64_t`s).
    let info: [u64; 5] = unsafe { pid_info(pid, PROC_PIDCOALITIONINFO) }?;
    (info[0] != 0).then_some(info[0])
}

/// `PROC_PIDTASKALLINFO`: process info and task metrics (CPU time, memory) in one call. Fails
/// for processes owned by other users.
pub fn task(pid: i32) -> Option<Task> {
    // SAFETY: `proc_taskallinfo` is the struct for `PROC_PIDTASKALLINFO`.
    let all: libc::proc_taskallinfo = unsafe { pid_info(pid, libc::PROC_PIDTASKALLINFO) }?;
    let (numer, denom) = timebase();
    let t = &all.ptinfo;
    Some(Task {
        info: to_info(&all.pbsd),
        cpu_ns: (t.pti_total_user + t.pti_total_system) * numer / denom,
        resident: t.pti_resident_size,
    })
}

fn vnode_path(v: &libc::vnode_info_path) -> Option<PathBuf> {
    let path = &v.vip_path;
    // SAFETY: `vip_path` is an inline `c_char` array inside `v`, sliced to its exact byte size.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(path.as_ptr().cast::<u8>(), std::mem::size_of_val(path)) };
    let s = CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()?;
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Current working directory of the process.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    // SAFETY: `proc_vnodepathinfo` is the struct for `PROC_PIDVNODEPATHINFO`.
    let info: libc::proc_vnodepathinfo = unsafe { pid_info(pid, libc::PROC_PIDVNODEPATHINFO)? };
    vnode_path(&info.pvi_cdir)
}

/// Physical memory footprint (`ri_phys_footprint`), matching what Activity Monitor reports.
pub fn footprint(pid: i32) -> Option<u64> {
    let mut ru = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `rusage_info_v2` is the struct expected by `RUSAGE_INFO_V2`.
    let r = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, ru.as_mut_ptr().cast()) };
    // SAFETY: populated by the kernel (and zero-initialized beforehand).
    (r == 0).then(|| unsafe { ru.assume_init() }.ri_phys_footprint)
}

/// `proc_fdtype` values for files/directories (`PROX_FDTYPE_VNODE`) and sockets.
const PROX_FDTYPE_VNODE: u32 = 1;
const PROX_FDTYPE_SOCKET: u32 = 2;
/// `PROC_PIDFDVNODEPATHINFO` and `PROC_PIDFDSOCKETINFO`.
const PROC_PIDFDVNODEPATHINFO: c_int = 2;
const PROC_PIDFDSOCKETINFO: c_int = 3;
/// Size of `struct socket_fdinfo` from `<sys/proc_info.h>` (on arm64 and x86_64).
const SOCKET_FDINFO_SIZE: usize = 792;

#[repr(C, align(8))]
struct SocketFdInfo([u8; SOCKET_FDINFO_SIZE]);

fn fds_of(pid: i32, kind: u32) -> Vec<i32> {
    // SAFETY: passing a null buffer only queries the required buffer size.
    let need = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if need <= 0 {
        return Vec::new();
    }
    let fd_size = std::mem::size_of::<libc::proc_fdinfo>();
    let empty = libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 };
    let mut fds = vec![empty; need as usize / fd_size + 16];
    let bytes = (fds.len() * fd_size) as c_int;
    // SAFETY: `fds` holds `bytes` bytes of `proc_fdinfo`, the struct for `PROC_PIDLISTFDS`.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Vec::new();
    }
    fds.truncate((got as usize / fd_size).min(fds.len()));
    fds.iter().filter(|f| f.proc_fdtype == kind).map(|f| f.proc_fd).collect()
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

/// Paths of files and directories opened by the process (`PROX_FDTYPE_VNODE`).
pub fn open_files(pid: i32) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let size = std::mem::size_of::<VnodeFdInfoWithPath>() as c_int;
    for fd in fds_of(pid, PROX_FDTYPE_VNODE) {
        let mut info = std::mem::MaybeUninit::<VnodeFdInfoWithPath>::zeroed();
        // SAFETY: `VnodeFdInfoWithPath` matches the layout of `struct vnode_fdinfowithpath`
        // (`<sys/proc_info.h>`), the struct for `PROC_PIDFDVNODEPATHINFO`.
        let r = unsafe { libc::proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEPATHINFO, info.as_mut_ptr().cast(), size) };
        if r == size {
            // SAFETY: populated by the kernel with `size` bytes.
            let info = unsafe { info.assume_init() };
            if let Some(p) = vnode_path(&info.pvip) {
                out.push(p);
            }
        }
    }
    out
}

/// Raw bytes of `struct socket_fdinfo` for descriptor `fd` of the process (see `SOCKET_FDINFO_SIZE`).
fn socket_info(pid: i32, fd: i32) -> Option<[u8; SOCKET_FDINFO_SIZE]> {
    let mut info = SocketFdInfo([0; SOCKET_FDINFO_SIZE]);
    // SAFETY: `info` is `SOCKET_FDINFO_SIZE` bytes with the required struct alignment.
    let r = unsafe {
        libc::proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, info.0.as_mut_ptr().cast(), SOCKET_FDINFO_SIZE as c_int)
    };
    (r as usize == SOCKET_FDINFO_SIZE).then_some(info.0)
}

/// Listening TCP sockets of the process.
pub fn listening(pid: i32) -> Vec<Listener> {
    let infos = fds_of(pid, PROX_FDTYPE_SOCKET).into_iter().filter_map(|fd| socket_info(pid, fd));
    infos.filter_map(|info| parse_socket(&info)).collect()
}

const SOCKINFO_TCP: i32 = 2;
const TSI_S_LISTEN: i32 = 1;
const INI_IPV4: u8 = 0x1;
const INI_IPV6: u8 = 0x2;

// Only a few fields of `struct socket_fdinfo` are read by offset: a `proc_fileinfo` (24 bytes)
// followed by `socket_info`, whose `soi_proto` union (containing `tcp_sockinfo`) starts at byte 240.
const OFF_FAMILY: usize = 24 + 160;
const OFF_KIND: usize = 24 + 232;
const PROTO: usize = 24 + 240;
// Offsets within `in_sockinfo` (and `tcp_sockinfo`, which begins with it).
const OFF_LPORT: usize = PROTO + 4;
const OFF_VFLAG: usize = PROTO + 24;
const OFF_LADDR: usize = PROTO + 48;
const OFF_TCP_STATE: usize = PROTO + 80;

fn i32_at(b: &[u8], off: usize) -> i32 {
    i32::from_ne_bytes(b[off..off + 4].try_into().unwrap())
}

fn parse_socket(b: &[u8]) -> Option<Listener> {
    let family = i32_at(b, OFF_FAMILY);
    if i32_at(b, OFF_KIND) != SOCKINFO_TCP || !(family == libc::AF_INET || family == libc::AF_INET6) {
        return None;
    }
    if i32_at(b, OFF_TCP_STATE) != TSI_S_LISTEN {
        return None;
    }
    // The port is stored in network byte order inside an `int`.
    let port = u16::from_be(i32_at(b, OFF_LPORT) as u16);
    if port == 0 {
        return None;
    }
    let vflag = b[OFF_VFLAG];
    if vflag & INI_IPV4 != 0 && vflag & INI_IPV6 == 0 {
        // `in4in6_addr`: 12 bytes of padding followed by the IPv4 address.
        let a = Ipv4Addr::new(b[OFF_LADDR + 12], b[OFF_LADDR + 13], b[OFF_LADDR + 14], b[OFF_LADDR + 15]);
        return Some(Listener { port, addr: IpAddr::V4(a), dual: false });
    }
    let raw: [u8; 16] = b[OFF_LADDR..OFF_LADDR + 16].try_into().ok()?;
    Some(Listener { port, addr: IpAddr::V6(Ipv6Addr::from(raw)), dual: vflag & INI_IPV4 != 0 })
}

/// Calls `sysctl` with a numeric MIB path: writes into `buf` and returns the byte count written.
fn sysctl_mib(mib: &mut [c_int], buf: &mut [u8]) -> Option<usize> {
    let mut size = buf.len();
    // SAFETY: `mib` and `buf` are owned by us with the reported lengths.
    let r = unsafe {
        libc::sysctl(mib.as_mut_ptr(), mib.len() as u32, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0)
    };
    (r == 0).then_some(size.min(buf.len()))
}

/// Maximum size of process arguments (`KERN_ARGMAX`, as expected by `KERN_PROCARGS2`).
fn arg_max() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| {
        let mut buf = [0u8; 4];
        match sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_ARGMAX], &mut buf) {
            Some(4) => (i32::from_ne_bytes(buf) as usize).max(1),
            _ => 1 << 20,
        }
    })
}

/// Raw `KERN_PROCARGS2` data for the process: `argc` (`i32`), executable path, null padding,
/// and null-separated arguments (followed by the environment).
fn procargs(pid: i32) -> Option<Vec<u8>> {
    let max = arg_max();
    // Try a small buffer first: almost all processes fit in 16 KB, avoiding allocating `ARG_MAX`
    // (1 MB) on the main thread for every PID.
    let small = max.min(16 * 1024);
    let mut buf = vec![0u8; small];
    match sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_PROCARGS2, pid], &mut buf) {
        // A full buffer may be truncated: the kernel does not error on overflow, it copies what fits.
        Some(n) if n < small || small >= max => {
            buf.truncate(n);
            return Some(buf);
        },
        None if small >= max => return None,
        _ => {},
    }
    // Zero-allocated: the OS does not back pages until the kernel writes into them.
    let mut buf = vec![0u8; max];
    let n = sysctl_mib(&mut [libc::CTL_KERN, libc::KERN_PROCARGS2, pid], &mut buf)?;
    buf.truncate(n);
    Some(buf)
}

/// Launch path and arguments (`argv`, at most 256) of the process.
pub fn args(pid: i32) -> Option<Args> {
    parse_procargs(&procargs(pid)?)
}

fn parse_procargs(b: &[u8]) -> Option<Args> {
    let argc = i32::from_ne_bytes(b.get(..4)?.try_into().ok()?).clamp(0, 256) as usize;
    let rest = &b[4..];
    let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    let exec = String::from_utf8_lossy(&rest[..end]).into_owned();
    let rest = &rest[end..];
    let start = rest.iter().position(|&c| c != 0).unwrap_or(rest.len());
    let argv = rest[start..].split(|&c| c == 0).take(argc).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    Some(Args { exec, argv })
}

/// Reads an `N`-byte `sysctl` value by name.
fn sysctl_bytes<const N: usize>(name: &str) -> Option<[u8; N]> {
    let name = CString::new(name).ok()?;
    let mut v = [0u8; N];
    let mut size = N;
    // SAFETY: `v` has the reported byte size.
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), v.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) };
    (r == 0 && size == N).then_some(v)
}

fn sysctl_i32(name: &str) -> Option<i32> {
    sysctl_bytes(name).map(i32::from_ne_bytes)
}

fn sysctl_u64(name: &str) -> Option<u64> {
    sysctl_bytes(name).map(u64::from_ne_bytes)
}

/// Reads a string `sysctl` value (e.g. `kern.osproductversion`).
pub fn sysctl_string(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    let mut size = 0usize;
    // SAFETY: queries the required buffer size with a null pointer.
    if unsafe { libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0
        || size == 0
    {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `buf` has `size` writable bytes.
    if unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    buf.truncate(buf.iter().position(|&b| b == 0).unwrap_or(size.min(buf.len())));
    String::from_utf8(buf).ok()
}

/// Atomically swaps the entries at `a` and `b` (files or directories on the same volume):
/// neither path is ever missing, even if the process crashes midway.
pub fn swap_paths(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &std::path::Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "ruta con byte nulo"))
    };
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: null-terminated strings alive for the call; `RENAME_SWAP` is a valid flag.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// `mach_timebase_info`: numerator and denominator to convert `mach_absolute_time` ticks (used
/// by `proc_taskallinfo` CPU times) to nanoseconds.
fn timebase() -> (u64, u64) {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    // The `libc` bindings are deprecated (pointing to the `mach2` crate).
    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
    }
    static TB: OnceLock<(u64, u64)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut tb = Timebase { numer: 1, denom: 1 };
        // SAFETY: populates the provided struct.
        unsafe { mach_timebase_info(&mut tb) };
        (tb.numer.max(1) as u64, tb.denom.max(1) as u64)
    })
}

/// Host Mach port, queried once and cached for all reads.
fn host() -> libc::mach_port_t {
    extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // SAFETY: takes no arguments.
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

/// System-wide CPU ticks (`HOST_CPU_LOAD_INFO`). Values are `u32` and wrap around: summed into
/// `u64` and only used via deltas with `wrapping_sub`.
pub fn cpu_times() -> Option<CpuTimes> {
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; 4] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `host_cpu_load_info` with its size in `natural_t` units.
    let r = unsafe {
        libc::host_statistics(
            host(),
            libc::HOST_CPU_LOAD_INFO,
            (&mut info as *mut libc::host_cpu_load_info).cast(),
            &mut count,
        )
    };
    if r != libc::KERN_SUCCESS {
        return None;
    }
    let t = |i: libc::c_int| info.cpu_ticks[i as usize] as u64;
    Some(CpuTimes {
        busy: t(libc::CPU_STATE_USER) + t(libc::CPU_STATE_SYSTEM) + t(libc::CPU_STATE_NICE),
        idle: t(libc::CPU_STATE_IDLE),
    })
}

/// Used and total memory, matching Activity Monitor: app memory (internal minus purgeable),
/// wired kernel memory, and compressed memory.
pub fn memory() -> Option<Memory> {
    static TOTAL: OnceLock<u64> = OnceLock::new();
    let total = *TOTAL.get_or_init(|| sysctl_u64("hw.memsize").unwrap_or(0));
    let mut vm = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `vm_statistics64` with its size in `natural_t` units.
    let r = unsafe { libc::host_statistics64(host(), libc::HOST_VM_INFO64, vm.as_mut_ptr().cast(), &mut count) };
    if r != libc::KERN_SUCCESS {
        return Some(Memory { used: 0, total });
    }
    // SAFETY: populated by the kernel (and zero-initialized beforehand).
    let vm = unsafe { vm.assume_init() };
    // SAFETY: takes no arguments.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    let app = (vm.internal_page_count as u64).saturating_sub(vm.purgeable_count as u64);
    let used = (app + vm.wire_count as u64 + vm.compressor_page_count as u64) * page;
    Some(Memory { used: used.min(total.max(used)), total })
}

/// System memory pressure level (`kern.memorystatus_vm_pressure_level`).
pub fn pressure() -> Pressure {
    match sysctl_i32("kern.memorystatus_vm_pressure_level") {
        Some(4) => Pressure::Critical,
        Some(2) => Pressure::Warn,
        _ => Pressure::Normal,
    }
}

/// Current user's temporary directory (`_CS_DARWIN_USER_TEMP_DIR`, same as `TMPDIR`), queried
/// from the system.
pub fn user_temp_dir() -> Option<PathBuf> {
    let mut buf = [0u8; 1024];
    // SAFETY: `confstr` writes at most `len` bytes, including the trailing NUL.
    let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    (1..=buf.len()).contains(&n).then(|| PathBuf::from(String::from_utf8_lossy(&buf[..n - 1]).into_owned()))
}

/// User ID and PID of the peer on a Unix socket.
pub fn peer(fd: BorrowedFd<'_>) -> Option<(u32, u32)> {
    let fd = fd.as_raw_fd();
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: open socket guaranteed by `BorrowedFd` and valid out-pointers.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 {
        return None;
    }
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `LOCAL_PEERPID` writes a `pid_t`.
    let r = unsafe {
        libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&mut pid as *mut libc::pid_t).cast(), &mut len)
    };
    (r == 0 && pid > 0).then_some((uid, pid as u32))
}

/// Runs `cmd` with macOS background priority (lowest CPU, disk, and network priority) and, in
/// case child processes do not inherit it, an optional `nice` value.
pub fn background(cmd: &mut Command, nice: Option<i32>) {
    // SAFETY: only `setpriority` (async-signal-safe) is called after fork.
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
    fn our_coalition_is_our_parents() {
        // The test runs in the coalition of its launcher (the terminal, cargo).
        let me = std::process::id() as i32;
        let parent = std::os::unix::process::parent_id() as i32;
        assert!(coalition(me).is_some_and(|c| Some(c) == coalition(parent)));
    }

    #[test]
    fn parses_procargs() {
        let mut b = 2i32.to_ne_bytes().to_vec();
        b.extend_from_slice(b"/usr/local/bin/node\0\0\0\0node\0server.js\0PATH=/bin\0");
        let a = parse_procargs(&b).unwrap();
        assert_eq!(a.exec, "/usr/local/bin/node");
        assert_eq!(a.argv, vec!["node".to_string(), "server.js".to_string()]);
        assert_eq!(parse_procargs(&[1, 0]), None);
    }

    #[test]
    fn knows_the_temp_dir() {
        assert!(user_temp_dir().is_some_and(|d| d.is_dir()));
    }

    #[test]
    fn swaps_directories_atomically_and_reads_os_version() {
        assert!(sysctl_string("kern.osproductversion").is_some_and(|s| !s.is_empty()));
        let dir = std::env::temp_dir().join(format!("midterm-swap-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("v"), "1").unwrap();
        std::fs::write(b.join("v"), "2").unwrap();
        swap_paths(&a, &b).unwrap();
        assert_eq!(std::fs::read_to_string(a.join("v")).unwrap(), "2");
        assert_eq!(std::fs::read_to_string(b.join("v")).unwrap(), "1");
        assert!(crate::proc::is_writable(&dir));
        assert!(!crate::proc::is_writable(std::path::Path::new("/System")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
