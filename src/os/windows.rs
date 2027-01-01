//! Preferencias y sesión del escritorio de Windows.
use std::path::PathBuf;
use std::time::Duration;

use winit::event_loop::EventLoopBuilder;

use crate::pane::UserEvent;

pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {
    ffi::win32::app_id();
}

// Al cerrar el último handle de cada pseudoconsola, Windows cierra sus clientes.
pub fn close_leftovers(_grace: Duration) {}

pub use ffi::win32::{idle_seconds, locale, reduce_motion};
pub fn touched() {}

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

pub fn installed_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    (!exe.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target"))).then_some(exe)
}
