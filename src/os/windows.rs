//! Windows desktop session and preferences.
use std::path::PathBuf;
use std::time::Duration;

use winit::event_loop::EventLoopBuilder;

use crate::pane::UserEvent;

pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {
    ffi::win32::app_id();
}

/// Only closes panes, each in its own `Job`: the update helper is not in any of them.
pub fn close_leftovers(grace: Duration, _spare: Option<u32>) {
    ffi::win32::pty::wait_for_shutdown(grace);
}

/// Moves to the Recycle Bin. Never deletes permanently without Windows' confirmation prompt.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    ffi::win32::recycle(path).map_err(|e| e.to_string())
}

/// The temp file handle is already closed. Windows may still briefly lock the destination if two
/// processes replace the same cache concurrently.
pub(super) fn persist_cache(mut tmp: tempfile::TempPath, path: &std::path::Path) -> std::io::Result<()> {
    for delay in [1, 2, 4, 8, 16, 32] {
        match tmp.persist(path) {
            Ok(()) => return Ok(()),
            // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION.
            Err(e) if matches!(e.error.raw_os_error(), Some(5 | 32 | 33)) => {
                tmp = e.path;
                std::thread::sleep(Duration::from_millis(delay));
            },
            Err(e) => return Err(e.error),
        }
    }
    tmp.persist(path).map_err(|e| e.error)
}

#[test]
fn a_locked_cache_keeps_its_previous_contents() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.json");
    super::write_private_cache(&path, b"old").unwrap();
    let guard = std::fs::File::options().read(true).share_mode(0).open(&path).unwrap();
    assert!(super::write_private_cache(&path, b"new").is_err());
    drop(guard);
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    super::write_private_cache(&path, b"new").unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"new");
}

pub use ffi::win32::{idle_seconds, locale, reduce_motion, ui_locale};
pub fn touched() {}

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// Plays the default Windows alert sound (used when `bell = "sound"`).
pub fn beep() {
    ffi::win32::beep();
}

pub fn installed_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    (!exe.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target"))).then_some(exe)
}
