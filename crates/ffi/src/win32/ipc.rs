//! Full-duplex MCP channel. Only accepts local connections from midterm's SID.
//! Windows provides the PID of each endpoint. A pending read must not block
//! replies from other threads, so each operation uses its own OVERLAPPED.

use std::fs::OpenOptions;
use std::io::{self, Error, ErrorKind, Read, Result, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::IO::*;

pub fn address(pid: u32) -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\midterm-{pid}"))
}

fn instance(name: &Path, first: bool) -> Result<OwnedHandle> {
    let path = super::wide(name.as_os_str()).ok_or(ErrorKind::InvalidInput)?;
    let sid = crate::proc::our_sid().ok_or(ErrorKind::PermissionDenied)?;
    // SAFETY: the SID comes from TokenUser. Both LocalAlloc blocks are freed once
    // no longer needed; CreateNamedPipe copies the security descriptor.
    unsafe {
        let mut string = null_mut();
        if ConvertSidToStringSidW(sid.as_ptr().cast_mut().cast(), &mut string) == 0 {
            return Err(Error::last_os_error());
        }
        let mut n = 0;
        while *string.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(string, n));
        LocalFree(string.cast());
        let dacl = format!("D:P(A;;GA;;;{sid})\0").encode_utf16().collect::<Vec<_>>();
        let mut descriptor = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            dacl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let flags = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let h = CreateNamedPipeW(
            path.as_ptr(),
            flags,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_TYPE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            0,
            &sa,
        );
        let err = Error::last_os_error();
        LocalFree(descriptor);
        if h == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        Ok(OwnedHandle::from_raw_handle(h))
    }
}

/// Waits for the operation before returning: the event, the OVERLAPPED struct, and
/// buffers borrowed by the OS remain alive until completion.
fn run(handle: &OwnedHandle, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> Result<usize> {
    // SAFETY: owned manual-reset event, unique to this operation.
    unsafe {
        let event = CreateEventW(null(), 1, 0, null());
        if event.is_null() {
            return Err(Error::last_os_error());
        }
        let event = OwnedHandle::from_raw_handle(event);
        let mut ov = OVERLAPPED { hEvent: event.as_raw_handle(), ..Default::default() };
        let raw = handle.as_raw_handle();
        if start(raw, &mut ov) == 0 {
            let err = Error::last_os_error();
            match err.raw_os_error().map(|n| n as u32) {
                Some(ERROR_IO_PENDING) => {},
                Some(ERROR_PIPE_CONNECTED) => return Ok(0),
                _ => return Err(err),
            }
        }
        let mut n = 0;
        if GetOverlappedResult(raw, &ov, &mut n, 1) == 0 {
            return Err(Error::last_os_error());
        }
        Ok(n as usize)
    }
}

pub struct Listener {
    path: PathBuf,
    next: OwnedHandle,
}

impl Listener {
    pub fn bind() -> Result<Self> {
        let path = address(std::process::id());
        Ok(Self { next: instance(&path, true)?, path })
    }

    pub fn accept(&mut self) -> Result<Pipe> {
        // SAFETY: no reads or writes occur on the instance until the connection completes.
        if let Err(err) = run(&self.next, |h, ov| unsafe { ConnectNamedPipe(h, ov) }) {
            // Replace the failed instance so the accept loop stays operational.
            if let Ok(fresh) = instance(&self.path, false) {
                self.next = fresh;
            }
            return Err(err);
        }
        let next = instance(&self.path, false)?;
        Ok(Pipe { file: Arc::new(std::mem::replace(&mut self.next, next)), server: true })
    }
}

pub struct Pipe {
    file: Arc<OwnedHandle>,
    server: bool,
}

impl Pipe {
    pub fn connect(pid: u32) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(address(pid))?;
        let stream = Self { file: Arc::new(file.into()), server: false };
        if stream.peer() != Some(pid) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }

    pub fn peer(&self) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: the handle is still open and pid points to an output ULONG.
        let ok = unsafe {
            if self.server {
                GetNamedPipeClientProcessId(self.file.as_raw_handle(), &mut pid)
            } else {
                GetNamedPipeServerProcessId(self.file.as_raw_handle(), &mut pid)
            }
        };
        (ok != 0 && crate::proc::info(pid as i32).is_some_and(|p| !p.zombie)).then_some(pid)
    }

    pub fn try_clone(&self) -> Result<Self> {
        Ok(Self { file: self.file.clone(), server: self.server })
    }

    /// Byte mode has no half-close. A lone NUL on its own line cannot be valid
    /// JSON and allows pending responses to be read.
    pub fn finish(&mut self) -> Result<()> {
        self.write_all(b"\n\0\n")
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // SAFETY: run waits until the OS stops writing to buf.
        let read = run(&self.file, |h, ov| unsafe {
            ReadFile(h, buf.as_mut_ptr(), buf.len().min(u32::MAX as usize) as u32, null_mut(), ov)
        });
        match read {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // SAFETY: run waits until the OS stops reading from buf.
        run(&self.file, |h, ov| unsafe {
            WriteFile(h, buf.as_ptr(), buf.len().min(u32::MAX as usize) as u32, null_mut(), ov)
        })
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_owner_and_bidirectional_pid() {
        let mut listener = Listener::bind().unwrap();
        assert!(Listener::bind().is_err());
        let pid = std::process::id();
        let mut client = Pipe::connect(pid).unwrap();
        let mut server = listener.accept().unwrap();
        assert_eq!(server.peer(), Some(pid));
        assert_eq!(client.peer(), Some(pid));
        let client_thread = std::thread::spawn(move || {
            client.write_all(&[1; 32768]).unwrap();
            let mut answer = vec![0; 524288];
            client.read_exact(&mut answer).unwrap();
            assert!(answer.iter().all(|&b| b == 2));
        });
        let mut request = vec![0; 32768];
        server.read_exact(&mut request).unwrap();
        assert!(request.iter().all(|&b| b == 1));
        server.write_all(&vec![2; 524288]).unwrap();
        client_thread.join().unwrap();
    }
}
