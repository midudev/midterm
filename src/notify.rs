//! Avisos del sistema: un agente te necesita o ha terminado mientras usas otra app. Pulsar el
//! aviso trae Midterm al frente con el panel de ese agente. Cada sistema los manda a su manera
//! (`macos.rs`, `linux.rs`, `windows.rs`), con las mismas funciones.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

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

/// Avisos que caben por panel en cada `WINDOW`. El estado del agente (`OSC 7501`) es texto que puede
/// escribir cualquier programa: un fichero no puede llenar el Centro de notificaciones. Con varios
/// de margen, el permiso que llega justo detrás de un turno acabado no se pierde.
const BURST: usize = 4;
const WINDOW: Duration = Duration::from_secs(12);
/// Cuándo se mostraron los últimos, con su panel.
static SENT: Mutex<Vec<(usize, Instant)>> = Mutex::new(Vec::new());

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
    if available() && allow(&mut SENT.lock().unwrap_or_else(|e| e.into_inner()), pane, Instant::now()) {
        sys::send(pane, title, body);
    }
}

/// ¿Cabe otro aviso del panel en el móvil? Llevan su propia cuenta: los del equipo no se la gastan.
pub fn allow_push(pane: usize) -> bool {
    static PUSHED: Mutex<Vec<(usize, Instant)>> = Mutex::new(Vec::new());
    allow(&mut PUSHED.lock().unwrap_or_else(|e| e.into_inner()), pane, Instant::now())
}

/// ¿Cabe otro aviso del panel? Si cabe, queda apuntado.
fn allow(sent: &mut Vec<(usize, Instant)>, pane: usize, now: Instant) -> bool {
    sent.retain(|(_, at)| now.saturating_duration_since(*at) < WINDOW);
    if sent.iter().filter(|(p, _)| *p == pane).count() >= BURST {
        return false;
    }
    sent.push((pane, now));
    true
}

/// Quita del Centro de notificaciones los avisos del panel (ya lo estás viendo).
pub fn clear(pane: usize) {
    if available() {
        sys::clear(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_cannot_flood_the_notifications() {
        let (mut sent, start) = (Vec::new(), Instant::now());
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Un turno acabado y, al momento, un permiso: los dos.
        assert!(allow(&mut sent, 1, at(0)) && allow(&mut sent, 1, at(200)));
        // Una ráfaga de un minuto, sin quitarle sitio a otro panel.
        let shown = (1..6000).filter(|i| allow(&mut sent, 1, at(200 + i * 10))).count();
        assert!((16..=22).contains(&shown), "{shown}");
        assert!(allow(&mut sent, 2, at(60_200)));
        assert!(sent.len() <= BURST + 1);
        // Pasada la ráfaga, vuelve a avisar.
        assert!(allow(&mut sent, 1, at(80_000)));
    }
}
