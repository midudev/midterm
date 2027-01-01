//! Preferencias y sesión del escritorio de Windows.
use std::path::PathBuf;
use std::time::Duration;

use winit::event_loop::EventLoopBuilder;

use crate::pane::UserEvent;

pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {
    ffi::win32::app_id();
}

/// Solo cierra los paneles, cada uno con su `Job`: el ayudante de la actualización no está en ninguno.
pub fn close_leftovers(grace: Duration, _spare: Option<u32>) {
    ffi::win32::pty::wait_for_shutdown(grace);
}

/// A la papelera de reciclaje. Nunca lo borra sin que lo confirmes en el aviso de Windows.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    ffi::win32::recycle(path).map_err(|e| e.to_string())
}

/// El descriptor del temporal ya está cerrado. Windows aún puede bloquear el
/// destino un instante si dos procesos sustituyen la misma caché a la vez.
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

pub use ffi::win32::{idle_seconds, locale, reduce_motion};
pub fn touched() {}

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

pub fn installed_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    (!exe.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target"))).then_some(exe)
}
