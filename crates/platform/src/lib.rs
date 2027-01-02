//! Platform-specific functionality that does not require `unsafe` (which lives in `ffi`).
//!
//! The interface is identical across platforms. Each OS has its implementation in its own file
//! (`macos.rs`, `linux.rs`) and only the matching one is compiled: Linux has no macOS code and
//! vice versa. New functions should share the same signature everywhere; shared helpers (such as
//! `spawn_reaped`) live here.
//!
//! - `data_dir`: where midterm stores its data (sessions, stats…).
//! - `open`, `open_text`, `reveal`: open a URL or file with its default app, open a text file
//!   in the editor, and reveal a file in the file manager.

#![forbid(unsafe_code)]

use std::io::Read;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

/// User's home directory (`HOME`).
#[cfg(unix)]
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Spawns `cmd` without waiting for it and reaps it on a background thread: dropping `Child`
/// without `wait` leaves a zombie process until the app exits. Returns its PID.
pub fn spawn_reaped(cmd: &mut Command) -> Option<u32> {
    let mut child = cmd.spawn().ok()?;
    let pid = child.id();
    let _ = std::thread::Builder::new().name("reap".into()).stack_size(64 * 1024).spawn(move || child.wait());
    Some(pid)
}

/// Captures stdout from `cmd` if it succeeds within `wait` (otherwise kills it). Reads while
/// running: beyond 64 KiB the pipe would fill up and deadlock.
///
/// Intended for querying external tools from the window thread, which cannot block forever.
pub fn output_within(cmd: &mut Command, wait: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + wait;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("child-output".into()).stack_size(64 * 1024).spawn(move || {
        let mut buf = Vec::new();
        let _ = tx.send(out.read_to_end(&mut buf).ok().map(|_| buf));
    });
    let text = reader.ok().and_then(|_| rx.recv_timeout(wait).ok().flatten());
    while text.is_some() && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return text.filter(|_| status.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// Spawns `cmd` with stdio redirected to null.
fn launch(mut cmd: Command) {
    spawn_reaped(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    #[cfg(unix)]
    fn reads_more_than_a_pipe_holds() {
        let start = Instant::now();
        let out = output_within(&mut sh("head -c 3000000 /dev/zero"), Duration::from_secs(5)).unwrap();
        assert_eq!(out.len(), 3_000_000);
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(output_within(&mut sh("printf hola"), Duration::from_secs(5)).as_deref(), Some(&b"hola"[..]));
        // Output from a failing command is discarded.
        assert_eq!(output_within(&mut sh("printf no; exit 1"), Duration::from_secs(5)), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_hung_program_is_killed_in_time() {
        let start = Instant::now();
        // Both with stdout open and with stdout closed.
        assert_eq!(output_within(&mut sh("exec sleep 30"), Duration::from_millis(200)), None);
        assert_eq!(output_within(&mut sh("exec sleep 30 >/dev/null"), Duration::from_millis(200)), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[cfg(unix)]
    fn spawn_reaped_leaves_no_zombie() {
        let pid = spawn_reaped(&mut Command::new("true")).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        // A zombie remains visible in `/proc` or `ps`; once reaped, it is gone.
        let alive = || {
            Command::new("ps").args(["-p", &pid.to_string()]).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
        };
        while alive() {
            assert!(Instant::now() < until, "el proceso {pid} no se ha recogido");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn data_dir_is_ours() {
        let d = data_dir();
        assert!(d.is_absolute() && d.ends_with("midterm"));
        let c = cache_dir();
        assert!(c.is_absolute());
    }
}
