//! User processes, CPU times, and listening ports. Windows PIDs can be recycled,
//! so authorization is always checked against the open handle without caching.
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::{null_mut, read_unaligned};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::ProcessStatus::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

use super::{Args, CpuTimes, Info, Listener, Memory, Pressure, Task};

// We never return processes from another account. The rest of midterm compares this
// opaque value, while actual identity checks compare the full SID bytes.
pub fn current_uid() -> u32 {
    1
}

fn owned(h: HANDLE) -> Option<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: only called with owned handles that must be closed with `CloseHandle`.
    Some(unsafe { OwnedHandle::from_raw_handle(h) })
}

fn user_sid(process: HANDLE) -> Option<Vec<u8>> {
    // SAFETY: `GetTokenInformation` writes the full SID into the aligned buffer,
    // which is copied before releasing the token and its memory.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = owned(token)?;
        let mut storage = [0usize; 64];
        let mut count = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut count,
        ) == 0
        {
            return None;
        }
        let sid = (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let size = GetLengthSid(sid) as usize;
        Some(std::slice::from_raw_parts(sid.cast(), size).to_vec())
    }
}

pub(crate) fn our_sid() -> Option<&'static [u8]> {
    static SID: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    // SAFETY: pseudo-handle for the current process; must not be closed.
    SID.get_or_init(|| user_sid(unsafe { GetCurrentProcess() })).as_deref()
}

fn open(pid: u32, extra: PROCESS_ACCESS_RIGHTS) -> Option<OwnedHandle> {
    // SAFETY: handle is not inherited; debug privileges are never requested.
    let handle = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | extra, 0, pid) })?;
    (user_sid(handle.as_raw_handle())? == our_sid()?).then_some(handle)
}

fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

fn image(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 512];
    loop {
        let mut size = buf.len() as u32;
        // SAFETY: input size is in UTF-16 code units; output length excludes the NUL terminator.
        if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) } != 0 {
            return Some(String::from_utf16_lossy(&buf[..size as usize]));
        }
        if buf.len() == 32768
            || std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        {
            return None;
        }
        buf.resize(32768, 0);
    }
}

fn details(handle: HANDLE) -> Option<(Info, u64)> {
    let mut basic = PROCESS_BASIC_INFORMATION::default();
    let (mut birth, mut end, mut kernel, mut user) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: both outputs are fixed-size structs owned by this stack frame.
    unsafe {
        if NtQueryInformationProcess(
            handle,
            ProcessBasicInformation,
            (&raw mut basic).cast(),
            size_of_val(&basic) as u32,
            null_mut(),
        ) < 0
            || GetProcessTimes(handle, &mut birth, &mut end, &mut kernel, &mut user) == 0
        {
            return None;
        }
    }
    let path = image(handle)?;
    let name = path.rsplit('\\').next()?.to_owned();
    let info = Info {
        ppid: basic.InheritedFromUniqueProcessId as u32,
        uid: current_uid(),
        name,
        start_us: (ticks(birth) / 10).saturating_sub(11_644_473_600_000_000),
        zombie: basic.ExitStatus != STILL_ACTIVE || ticks(end) != 0,
        stopped: false,
    };
    Some((info, (ticks(user) + ticks(kernel)).saturating_mul(100)))
}

pub fn info(pid: i32) -> Option<Info> {
    Some(details(open(pid as u32, 0)?.as_raw_handle())?.0)
}
pub fn path(pid: i32) -> Option<String> {
    image(open(pid as u32, 0)?.as_raw_handle())
}

fn resident(h: HANDLE) -> Option<u64> {
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: struct type and `cb` size correspond to the same struct version.
    if unsafe { GetProcessMemoryInfo(h, &mut c, size_of_val(&c) as u32) } == 0 {
        return None;
    }
    Some(c.WorkingSetSize as u64)
}

pub fn task(pid: i32) -> Option<Task> {
    let h = open(pid as u32, 0)?;
    let (info, cpu_ns) = details(h.as_raw_handle())?;
    Some(Task { info, cpu_ns, resident: resident(h.as_raw_handle()).unwrap_or_default() })
}

pub fn footprint(pid: i32) -> Option<u64> {
    resident(open(pid as u32, 0)?.as_raw_handle())
}

/// Queries the command line from the OS with limited query access. If a process is
/// exiting or Windows does not expose its arguments, the executable name suffices.
fn command_line(h: HANDLE) -> Option<Vec<String>> {
    let mut bytes = 0;
    // SAFETY: first call queries the required size; second call writes into aligned memory.
    // The string's offset and length are bounds-checked within that buffer.
    unsafe {
        NtQueryInformationProcess(h, ProcessCommandLineInformation, null_mut(), 0, &mut bytes);
        if !(size_of::<UNICODE_STRING>()..=131072).contains(&(bytes as usize)) {
            return None;
        }
        let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        if NtQueryInformationProcess(h, ProcessCommandLineInformation, buf.as_mut_ptr().cast(), bytes, null_mut()) < 0 {
            return None;
        }
        let command = &*buf.as_ptr().cast::<UNICODE_STRING>();
        let offset = (command.Buffer as usize).checked_sub(buf.as_ptr() as usize)?;
        let len = command.Length as usize;
        if len == 0 || (offset | len) & 1 != 0 || offset.checked_add(len)? > bytes as usize {
            return None;
        }
        let mut wide = std::slice::from_raw_parts(buf.as_ptr().cast::<u16>().add(offset / 2), len / 2).to_vec();
        wide.push(0);
        let mut argc = 0;
        let argv = CommandLineToArgvW(wide.as_ptr(), &mut argc);
        if argv.is_null() || argc <= 0 {
            if !argv.is_null() {
                LocalFree(argv.cast());
            }
            return None;
        }
        let args = (0..argc as usize)
            .map(|i| {
                let p = *argv.add(i);
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
            })
            .collect();
        LocalFree(argv.cast());
        Some(args)
    }
}

pub fn args(pid: i32) -> Option<Args> {
    let h = open(pid as u32, 0)?;
    let exec = image(h.as_raw_handle())?;
    let argv = command_line(h.as_raw_handle()).unwrap_or_else(|| vec![exec.clone()]);
    Some(Args { exec, argv })
}

fn tree() -> Vec<(u32, u32)> {
    let mut rows = Vec::new();
    // SAFETY: process list snapshot only; owned for the duration of enumeration.
    unsafe {
        let Some(s) = owned(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)) else { return rows };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(s.as_raw_handle(), &mut entry);
        while ok != 0 {
            rows.push((entry.th32ProcessID, entry.th32ParentProcessID));
            ok = Process32NextW(s.as_raw_handle(), &mut entry);
        }
    }
    rows
}

pub fn all_pids() -> Vec<u32> {
    tree().into_iter().map(|(pid, _)| pid).collect()
}

/// Enumerating all Windows processes once per node in the terminal tree is
/// quadratic. This cache is only used to discover children; each candidate's
/// identity and state are always verified from its process handle.
fn with_children<T>(f: impl FnOnce(&HashMap<u32, Vec<u32>>) -> T) -> T {
    type Children = HashMap<u32, Vec<u32>>;
    thread_local! {
        static TABLE: std::cell::RefCell<Option<(Instant, Children)>> = const { std::cell::RefCell::new(None) };
    }
    TABLE.with_borrow_mut(|cache| {
        if cache.as_ref().is_none_or(|(time, _)| time.elapsed() >= Duration::from_millis(100)) {
            let mut rows = Children::new();
            for (pid, parent) in tree() {
                if pid != parent {
                    rows.entry(parent).or_default().push(pid);
                }
            }
            *cache = Some((Instant::now(), rows));
        }
        f(&cache.as_ref().unwrap().1)
    })
}

pub fn children(parent: u32) -> Vec<u32> {
    with_children(|rows| rows.get(&parent).cloned().unwrap_or_default())
}

/// Descendants of a shell or launcher, breadth-first (closest first).
pub fn group(root: i32) -> Vec<i32> {
    with_children(|rows| {
        let mut pids = vec![root];
        let mut i = 0;
        while i < pids.len() {
            if let Some(children) = rows.get(&(pids[i] as u32)) {
                for &pid in children {
                    if pids.len() >= 128 {
                        return pids;
                    }
                    if !pids.contains(&(pid as i32)) {
                        pids.push(pid as i32);
                    }
                }
            }
            i += 1;
        }
        pids
    })
}

pub fn cpu_times() -> Option<CpuTimes> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: three output `FILETIME` pointers. Kernel time includes idle time.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let idle = ticks(idle);
    Some(CpuTimes { busy: (ticks(kernel) + ticks(user)).saturating_sub(idle), idle })
}

pub fn memory() -> Option<Memory> {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: struct size and version field are initialized.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    Some(Memory { used: m.ullTotalPhys.saturating_sub(m.ullAvailPhys), total: m.ullTotalPhys })
}

pub fn pressure() -> Pressure {
    let Some(m) = memory() else { return Pressure::Normal };
    match m.used * 100 / m.total.max(1) {
        95.. => Pressure::Critical,
        85.. => Pressure::Warn,
        _ => Pressure::Normal,
    }
}

fn tcp(rows: &mut HashMap<u32, Vec<Listener>>, family: u16) {
    // SAFETY: the first DWORD is the row count; both variants are 4-byte-aligned integer
    // structs. Each row size is checked before reading.
    unsafe {
        let mut bytes = 0u32;
        let query = |p, n| GetExtendedTcpTable(p, n, 0, family.into(), TCP_TABLE_OWNER_PID_LISTENER, 0);
        query(null_mut(), &mut bytes);
        for _ in 0..3 {
            if !(4..=64 * 1024 * 1024).contains(&bytes) {
                break;
            }
            let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
            match query(buf.as_mut_ptr().cast(), &mut bytes) {
                ERROR_INSUFFICIENT_BUFFER => continue,
                NO_ERROR => {},
                _ => break,
            }
            let v4 = family == AF_INET;
            let size = if v4 { size_of::<MIB_TCPROW_OWNER_PID>() } else { size_of::<MIB_TCP6ROW_OWNER_PID>() };
            for row in buf[1..].chunks_exact(size / 4).take(buf[0] as usize) {
                let (pid, port, addr) = if v4 {
                    let r = read_unaligned(row.as_ptr().cast::<MIB_TCPROW_OWNER_PID>());
                    (r.dwOwningPid, r.dwLocalPort, r.dwLocalAddr.to_ne_bytes().into())
                } else {
                    let r = read_unaligned(row.as_ptr().cast::<MIB_TCP6ROW_OWNER_PID>());
                    (r.dwOwningPid, r.dwLocalPort, r.ucLocalAddr.into())
                };
                rows.entry(pid).or_default().push(Listener { addr, port: u16::from_be(port as u16), dual: false });
            }
            break;
        }
    }
}

/// Single read of both TCP tables shared across the whole process sweep on this thread.
pub fn listening(pid: i32) -> Vec<Listener> {
    type Listeners = HashMap<u32, Vec<Listener>>;
    thread_local! {
        static TABLE: std::cell::RefCell<Option<(Instant, Listeners)>> = const { std::cell::RefCell::new(None) };
    }
    TABLE.with_borrow_mut(|cache| {
        if cache.as_ref().is_none_or(|(time, _)| time.elapsed() >= Duration::from_millis(100)) {
            let mut rows = Listeners::new();
            tcp(&mut rows, AF_INET);
            tcp(&mut rows, AF_INET6);
            *cache = Some((Instant::now(), rows));
        }
        cache.as_ref().and_then(|(_, rows)| rows.get(&(pid as u32)).cloned()).unwrap_or_default()
    })
}

pub fn background(cmd: &mut Command, nice: Option<i32>) {
    cmd.creation_flags(background_flags(nice));
}

fn background_flags(nice: Option<i32>) -> u32 {
    CREATE_NO_WINDOW | if nice.is_some() { BELOW_NORMAL_PRIORITY_CLASS } else { 0 }
}

/// Whether process `pid` is still running.
pub fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: wait handle closed when `OwnedHandle` is dropped.
    let Some(handle) = owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) }) else {
        return false;
    };
    // SAFETY: non-blocking check on a valid handle. A process can exit even with
    // exit code `STILL_ACTIVE`, so we check the process wait state instead.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

/// Private job object for time-bounded agent queries. Neither the terminal's process
/// group is touched nor are processes killed by name lookup.
pub struct Job(OwnedHandle);
impl Job {
    /// Spawns `cmd` in the background (see `background`) inside its own job object. Starts suspended
    /// and resumes only after assignment so nothing spawned earlier can escape `terminate`.
    pub fn spawn(cmd: &mut Command, nice: Option<i32>) -> std::io::Result<(std::process::Child, Option<Self>)> {
        use windows_sys::Win32::System::JobObjects::*;
        let mut child = cmd.creation_flags(background_flags(nice) | CREATE_SUSPENDED).spawn()?;
        // SAFETY: anonymous job object and the child handle remains alive.
        let job = unsafe {
            owned(CreateJobObjectW(std::ptr::null(), std::ptr::null()))
                .filter(|job| AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0)
        };
        if !resume(child.id()) {
            let e = std::io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, job.map(Self)))
    }

    pub fn terminate(&self) {
        // SAFETY: only terminates the process tree assigned in `spawn`.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}

/// Resumes a process created with `CREATE_SUSPENDED`. `Child` does not expose its thread handle,
/// so we locate it via a snapshot; the PID cannot be reused while `Child` is alive.
fn resume(pid: u32) -> bool {
    // SAFETY: snapshot and threads use owned handles, and the struct has `dwSize` initialized.
    unsafe {
        let Some(all) = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)) else { return false };
        let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..std::mem::zeroed() };
        let mut resumed = false;
        let mut more = Thread32First(all.as_raw_handle(), &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = owned(OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID));
                resumed |= thread.is_some_and(|t| ResumeThread(t.as_raw_handle()) != u32::MAX);
            }
            more = Thread32Next(all.as_raw_handle(), &mut entry) != 0;
        }
        resumed
    }
}

/// Stop request from the ports and processes panels. Only affects our own non-critical processes.
pub fn stop(pid: u32, force: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if pid <= 4 || pid == std::process::id() {
        return false;
    }
    let Some(h) = open(pid, if force { PROCESS_TERMINATE } else { 0 }) else { return false };
    unsafe extern "system" fn close(hwnd: HWND, pid: LPARAM) -> i32 {
        let mut owner = 0;
        // SAFETY: system-enumerated window; only closes visible windows owned by this PID.
        if GetWindowThreadProcessId(hwnd, &mut owner) != 0 && owner == pid as u32 && IsWindowVisible(hwnd) != 0 {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        1
    }
    // SAFETY: handle stays open for the call. If the process has no windows, the
    // same grace period before force-killing applies as on other platforms.
    unsafe {
        let mut critical = 0;
        if IsProcessCritical(h.as_raw_handle(), &mut critical) == 0 || critical != 0 {
            return false;
        }
        if force {
            TerminateProcess(h.as_raw_handle(), 1) != 0
        } else {
            EnumWindows(Some(close), pid as LPARAM) != 0
        }
    }
}

/// Queries only the agent presence file. Windows lets us ask the OS which processes
/// hold it open without scanning process handles or memory.
pub fn file_in_use_by(path: &std::path::Path, pids: &[i32]) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Wdk::Storage::FileSystem::{FileProcessIdsUsingFileInformation, NtQueryInformationFile};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES};
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    let Ok(file) = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    else {
        return false;
    };
    let mut status = IO_STATUS_BLOCK::default();
    let mut data = [0usize; 65];
    // SAFETY: synchronous handle. Output contains the process count (`ULONG`, padded
    // to `ULONG_PTR`) followed by pointer-sized process IDs.
    let result = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut status,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            FileProcessIdsUsingFileInformation,
        )
    };
    result == 0 && data[1..].iter().take(data[0] as u32 as usize).any(|p| pids.contains(&(*p as i32)))
}
