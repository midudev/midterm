//! El portapapeles de Linux: en Wayland usa `wl-paste`/`wl-copy` si están disponibles (proceso
//! propio con su conexión Wayland, que se puede matar al vencer `PASTE_WAIT` sin dejar hilos
//! colgando sobre el `wl_display` de winit) y, si no, `copypasta` sincronizando el cierre. En X11,
//! `x11-clipboard`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use copypasta::ClipboardProvider;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

/// Lo más que espera pegar al programa dueño del portapapeles.
const PASTE_WAIT: Duration = Duration::from_secs(2);

enum Backend {
    /// Proceso externo (`wl-paste`/`wl-copy`): conexión Wayland independiente, sin prestar `wl_display`.
    WlClipboard,
    /// `copypasta` (`smithay-clipboard` en Wayland o `x11-clipboard` en X11).
    Provider {
        board: Arc<Mutex<Box<dyn ClipboardProvider>>>,
        worker: Option<JoinHandle<()>>,
    },
}

pub struct Clipboard(Backend);

fn has_exe(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).filter(|d| d.is_absolute()).any(|d| {
        std::fs::metadata(d.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

impl Clipboard {
    /// El portapapeles del servidor gráfico de `window`. `None` si no se puede abrir.
    ///
    /// En Wayland, si se recurre a `smithay-clipboard`, el portapapeles usa la conexión de la
    /// ventana y debe soltarse antes de que acabe el bucle de eventos de winit.
    pub fn new(window: &impl HasDisplayHandle) -> Option<Clipboard> {
        match window.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(h) => {
                if has_exe("wl-paste") && has_exe("wl-copy") {
                    return Some(Clipboard(Backend::WlClipboard));
                }
                // SAFETY: `h.display` es el `wl_display` de winit, vivo mientras dure su bucle
                // de eventos; `Drop` sincroniza cualquier hilo en curso antes de liberar.
                let (_, clipboard) =
                    unsafe { copypasta::wayland_clipboard::create_clipboards_from_external(h.display.as_ptr()) };
                Some(Clipboard(Backend::Provider {
                    board: Arc::new(Mutex::new(Box::new(clipboard))),
                    worker: None,
                }))
            },
            _ => {
                let x11 = copypasta::x11_clipboard::X11ClipboardContext::<copypasta::x11_clipboard::Clipboard>::new();
                Some(Clipboard(Backend::Provider {
                    board: Arc::new(Mutex::new(Box::new(x11.ok()?))),
                    worker: None,
                }))
            },
        }
    }

    /// El texto del portapapeles, si llega en `PASTE_WAIT`.
    pub fn get(&mut self) -> Option<String> {
        match &mut self.0 {
            Backend::WlClipboard => {
                let mut child = Command::new("wl-paste")
                    .arg("--no-newline")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()?;
                let deadline = Instant::now() + PASTE_WAIT;
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if !status.success() {
                                return None;
                            }
                            let mut buf = Vec::new();
                            let mut out = child.stdout.take()?;
                            std::io::Read::read_to_end(&mut out, &mut buf).ok()?;
                            return String::from_utf8(buf).ok();
                        },
                        Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                        _ => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return None;
                        },
                    }
                }
            },
            Backend::Provider { board, worker } => {
                if worker.as_ref().is_some_and(|w| !w.is_finished()) {
                    return None;
                }
                if let Some(prev) = worker.take() {
                    let _ = prev.join();
                }
                let board = board.clone();
                if board.try_lock().is_err() {
                    return None;
                }
                let (tx, rx) = mpsc::channel();
                let handle = std::thread::Builder::new()
                    .name("clipboard".into())
                    .spawn(move || {
                        let text = board.lock().ok().and_then(|mut b| b.get_contents().ok());
                        let _ = tx.send(text);
                    })
                    .ok()?;
                let res = rx.recv_timeout(PASTE_WAIT).ok().flatten();
                if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    *worker = Some(handle);
                }
                res
            },
        }
    }

    /// Copia `text` (si una lectura colgada no lo tiene ocupado).
    pub fn set(&mut self, text: &str) {
        match &mut self.0 {
            Backend::WlClipboard => {
                if let Ok(mut child) = Command::new("wl-copy")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    let _ = std::thread::Builder::new()
                        .name("wl-copy-reap".into())
                        .stack_size(64 * 1024)
                        .spawn(move || child.wait());
                }
            },
            Backend::Provider { board, .. } => {
                if let Ok(mut b) = board.try_lock() {
                    let _ = b.set_contents(text.to_string());
                }
            },
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        if let Backend::Provider { worker, .. } = &mut self.0 {
            if let Some(handle) = worker.take() {
                // Esperar brevemente a que el hilo termine antes de que winit libere `wl_display`.
                let deadline = Instant::now() + PASTE_WAIT;
                while !handle.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if handle.is_finished() {
                    let _ = handle.join();
                }
            }
        }
    }
}
