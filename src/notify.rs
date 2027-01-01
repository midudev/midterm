//! Avisos del sistema: un agente te necesita o ha terminado mientras usas otra app. Pulsar el
//! aviso trae Midterm al frente con el panel de ese agente. Cada sistema los manda a su manera
//! (`macos.rs`, `linux.rs`, `windows.rs`), con las mismas funciones.

use std::sync::OnceLock;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;

/// Lo que se hace al pulsar un aviso: recibe el panel.
type OnClick = Box<dyn Fn(usize) + Send + Sync>;

static ON_CLICK: OnceLock<OnClick> = OnceLock::new();
static AVAILABLE: OnceLock<bool> = OnceLock::new();

/// Prepara los avisos (desde el hilo principal, con la app ya creada). Devuelve si hay.
pub fn init(on_click: impl Fn(usize) + Send + Sync + 'static) -> bool {
    *AVAILABLE.get_or_init(|| {
        let _ = ON_CLICK.set(Box::new(on_click));
        sys::init()
    })
}

pub fn available() -> bool {
    AVAILABLE.get().copied().unwrap_or(false)
}

/// Pide permiso para mostrar avisos (el sistema solo pregunta la primera vez).
pub fn request_permission() {
    static ASKED: OnceLock<()> = OnceLock::new();
    if available() && ASKED.set(()).is_ok() {
        sys::request_permission();
    }
}

/// Muestra un aviso del panel `pane`. Los de un mismo panel se agrupan.
pub fn send(pane: usize, title: &str, body: &str) {
    if available() {
        sys::send(pane, title, body);
    }
}

/// Quita del Centro de notificaciones los avisos del panel (ya lo estás viendo).
pub fn clear(pane: usize) {
    if available() {
        sys::clear(pane);
    }
}
