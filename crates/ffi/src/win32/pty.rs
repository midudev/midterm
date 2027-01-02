//! ConPTY with two independent synchronous pipes, so midterm keeps the same batched
//! readers and Alacritty parser across all platforms.
//! When the shell exits or a pane closes, a waiter thread closes the pseudoconsole.
//! ClosePseudoConsole may block until the reader consumes the last frame.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Threading::*;

use super::wide;

// Dropping Pty only signals the closer thread. If main exits before it calls
// ClosePseudoConsole, a shell may stay alive holding a lock on its directory.
static SESSIONS: Mutex<usize> = Mutex::new(0);
static CLOSED: Condvar = Condvar::new();

struct Session;

impl Session {
    fn register() -> Self {
        *SESSIONS.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Self
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut count = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
        *count -= 1;
        if *count == 0 {
            CLOSED.notify_all();
        }
    }
}

/// Called only on exit, after dropping all panes. One shared deadline for all
/// consoles, including Windows versions before 11 24H2 where closing blocks.
pub fn wait_for_shutdown(grace: Duration) {
    let active = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    drop(CLOSED.wait_timeout_while(active, grace, |count| *count != 0));
}

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: CreatePseudoConsole succeeded and Console is the sole owner.
        unsafe {
            ClosePseudoConsole(self.0);
        }
    }
}

pub struct Pty {
    pid: u32,
    console: Arc<Mutex<Option<Console>>>,
    close: Arc<OwnedHandle>,
}

fn size(cols: u16, lines: u16) -> COORD {
    COORD { X: cols.clamp(1, i16::MAX as u16) as i16, Y: lines.clamp(1, i16::MAX as u16) as i16 }
}

impl Pty {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn resize(&self, cols: u16, lines: u16) {
        if let Some(ref console) = *self.console.lock().unwrap_or_else(|e| e.into_inner()) {
            // SAFETY: the mutex prevents closing during the call.
            unsafe {
                ResizePseudoConsole(console.0, size(cols, lines));
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: the waiter thread holds another reference to the same event.
        unsafe {
            SetEvent(self.close.as_raw_handle());
        }
    }
}

/// Quoting compatible with CommandLineToArgvW. The application path is also passed
/// separately so a path containing spaces cannot resolve to a different executable.
fn command_line(exe: &Path, args: &[String]) -> Result<Vec<u16>> {
    let mut line = vec![b'"' as u16];
    line.extend(exe.as_os_str().encode_wide());
    line.push(b'"' as u16);
    for arg in args {
        line.push(32);
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            line.extend(arg.encode_utf16());
            continue;
        }
        line.push(34);
        let mut slashes = 0;
        for c in arg.encode_utf16() {
            if c == 92 {
                slashes += 1;
                continue;
            }
            line.extend(std::iter::repeat_n(92, if c == 34 { slashes * 2 + 1 } else { slashes }));
            slashes = 0;
            line.push(c);
        }
        line.extend(std::iter::repeat_n(92, slashes * 2));
        line.push(34);
    }
    if line.len() >= 32767 || line.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    line.push(0);
    Ok(line)
}

fn environment(overrides: &HashMap<String, String>) -> Result<Vec<u16>> {
    let mut entries = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        entries.insert(name.to_ascii_uppercase(), (name, value));
    }
    for (name, value) in overrides {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        entries.insert(OsStr::new(name).to_ascii_uppercase(), (name.into(), value.into()));
    }
    let mut block = Vec::new();
    for (_, (name, value)) in entries {
        block.extend(name.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn start(
    console: &Console,
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<(OwnedHandle, u32)> {
    if !exe.is_absolute() || !cwd.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let app = wide(exe.as_os_str()).ok_or(io::ErrorKind::InvalidInput)?;
    let dir = wide(cwd.as_os_str()).ok_or(io::ErrorKind::InvalidInput)?;
    let mut line = command_line(exe, args)?;
    let vars = environment(env)?;
    // SAFETY: the attribute list lives in aligned memory until after CreateProcessW.
    // The HPCON is passed by value and no handles from the app are inherited.
    unsafe {
        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        if bytes == 0 {
            return Err(Error::last_os_error());
        }
        let mut list = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let attrs = list.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(attrs, 1, 0, &mut bytes) == 0 {
            return Err(Error::last_os_error());
        }
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // With all three handles set to NULL, the shell opens the ConPTY channels even
        // when midterm is launched from another terminal with redirected stdout.
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.lpAttributeList = attrs;
        let mut child = PROCESS_INFORMATION::default();
        let ok = UpdateProcThreadAttribute(
            attrs,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as *const _,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        ) != 0
            && CreateProcessW(
                app.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                vars.as_ptr().cast(),
                dir.as_ptr(),
                &info.StartupInfo,
                &mut child,
            ) != 0;
        let error = (!ok).then(Error::last_os_error);
        DeleteProcThreadAttributeList(attrs);
        if let Some(e) = error {
            return Err(e);
        }
        CloseHandle(child.hThread);
        Ok((OwnedHandle::from_raw_handle(child.hProcess), child.dwProcessId))
    }
}

// ConPTY requires synchronous I/O. Do not rely on std::io::pipe using it on Windows.
fn channel() -> Result<(File, File)> {
    let (mut reader, mut writer) = (null_mut(), null_mut());
    // SAFETY: CreatePipe returns two private handles and each File takes ownership of one.
    unsafe {
        if windows_sys::Win32::System::Pipes::CreatePipe(&mut reader, &mut writer, null(), 0) == 0 {
            return Err(Error::last_os_error());
        }
        Ok((File::from_raw_handle(reader), File::from_raw_handle(writer)))
    }
}

/// Returns (session, output, input). Output is drained to EOF even if the pane is closed.
pub fn spawn(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
    cols: u16,
    lines: u16,
) -> Result<(Pty, File, File)> {
    let (input, writer) = channel()?;
    let (reader, output) = channel()?;
    // SAFETY: private unnamed event, shared via Arc between the pane and the thread.
    let close = unsafe {
        let handle = CreateEventW(null(), 1, 0, null());
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        Arc::new(OwnedHandle::from_raw_handle(handle))
    };
    let mut id = 0;
    // SAFETY: both pipes are open and distinct. Windows duplicates their endpoints.
    let hr =
        unsafe { CreatePseudoConsole(size(cols, lines), input.as_raw_handle(), output.as_raw_handle(), 0, &mut id) };
    if hr < 0 {
        return Err(Error::other(format!("CreatePseudoConsole: {hr:#x}")));
    }
    let console = Console(id);
    drop((input, output));
    let (child, pid) = start(&console, exe, args, cwd, env)?;
    let console = Arc::new(Mutex::new(Some(console)));
    let pty = Pty { pid, console: console.clone(), close: close.clone() };
    // Register before spawning the thread, even if closed as soon as the window appears.
    let session = Session::register();
    std::thread::Builder::new().name("conpty-exit".into()).spawn(move || {
        let handles = [child.as_raw_handle(), close.as_raw_handle()];
        // SAFETY: the process and event handles stay alive for the duration of the wait.
        let closed_by_pane = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 + 1 };
        let to_close = console.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(to_close);
        if closed_by_pane {
            // If the pane closes during startup, the shell may miss CTRL_CLOSE_EVENT.
            // Give it time to exit and reserve the final second of the app's shutdown
            // grace period for Windows to finish releasing its resources.
            // SAFETY: uses only the handle returned by CreateProcessW for our shell.
            // Does not look up by PID or terminate unrelated process trees.
            unsafe {
                if WaitForSingleObject(child.as_raw_handle(), 2000) == WAIT_TIMEOUT {
                    TerminateProcess(child.as_raw_handle(), 1);
                    WaitForSingleObject(child.as_raw_handle(), 750);
                }
            }
        }
        drop(session);
    })?;
    Ok((pty, reader, writer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn escapes_spaces_quotes_and_final_backslashes() {
        let line =
            command_line(Path::new(r"C:\Program Files\sh.exe"), &["".into(), "x\"y".into(), "a b\\".into()]).unwrap();
        assert_eq!(String::from_utf16_lossy(&line[..line.len() - 1]), r#""C:\Program Files\sh.exe" "" "x\"y" "a b\\""#);
    }

    #[test]
    fn conpty_input_resize_output_and_exit() {
        let exe = std::env::var_os("ComSpec").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let (pty, mut reader, mut writer) = spawn(
            Path::new(&exe),
            &["/d".into(), "/q".into()],
            &cwd,
            &HashMap::from([("MIDTERM_TEST".into(), "conpty-ok".into())]),
            80,
            24,
        )
        .unwrap();
        assert_ne!(pty.pid(), 0);
        pty.resize(110, 30);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = reader.read_to_string(&mut out);
            let _ = tx.send(out);
        });
        writer.write_all(b"echo %MIDTERM_TEST%\rexit\r").unwrap();
        let output = rx.recv_timeout(Duration::from_secs(15)).expect("ConPTY did not close");
        assert!(output.contains("conpty-ok"), "{output:?}");
    }

    #[test]
    fn closing_a_live_console_releases_the_shell_before_shutdown() {
        let exe = std::env::var_os("ComSpec").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let (pty, mut reader, _writer) = spawn(
            Path::new(&exe),
            &["/d".into(), "/q".into(), "/k".into(), "echo ready".into()],
            &cwd,
            &HashMap::new(),
            80,
            24,
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut first = [0; 128];
            if reader.read(&mut first).is_ok_and(|n| n != 0) {
                let _ = tx.send(());
            }
            let _ = io::copy(&mut reader, &mut io::sink());
        });
        rx.recv_timeout(Duration::from_secs(10)).expect("ConPTY did not start");
        let pid = pty.pid();
        assert!(crate::proc::is_alive(pid));
        drop(pty);
        wait_for_shutdown(Duration::from_secs(3));
        assert!(!crate::proc::is_alive(pid), "shell survived closing its terminal");
    }
}
