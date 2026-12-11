//! El portapapeles de Linux con copypasta (lo que usa Alacritty): smithay-clipboard en Wayland,
//! que necesita la conexión de la ventana, y x11-clipboard en X11.

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use copypasta::ClipboardProvider;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

/// Lo más que espera pegar al programa dueño del portapapeles.
const PASTE_WAIT: Duration = Duration::from_secs(2);

/// En un `Arc<Mutex>`: la lectura va en otro hilo (ver `get`).
pub struct Clipboard(Arc<Mutex<Box<dyn ClipboardProvider>>>);

impl Clipboard {
    /// El portapapeles del servidor gráfico de `window`. `None` si no se puede abrir.
    ///
    /// En Wayland, el portapapeles usa la conexión de la ventana, que tiene que seguir abierta
    /// mientras exista: hay que soltarlo antes de que acabe el bucle de eventos de winit.
    pub fn new(window: &impl HasDisplayHandle) -> Option<Clipboard> {
        match window.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(h) => {
                // SAFETY: `h.display` es el `wl_display` de winit, vivo mientras dure su bucle
                // de eventos; quien lo llama suelta el portapapeles antes (ver arriba).
                let (_, clipboard) =
                    unsafe { copypasta::wayland_clipboard::create_clipboards_from_external(h.display.as_ptr()) };
                Some(Clipboard(Arc::new(Mutex::new(Box::new(clipboard)))))
            },
            _ => {
                let x11 = copypasta::x11_clipboard::X11ClipboardContext::<copypasta::x11_clipboard::Clipboard>::new();
                Some(Clipboard(Arc::new(Mutex::new(Box::new(x11.ok()?)))))
            },
        }
    }

    /// El texto del portapapeles, si llega en `PASTE_WAIT`. En Wayland se espera sin plazo a que
    /// el programa que lo tiene lo mande entero (smithay-clipboard): uno colgado, o el puente
    /// de WSLg atascado, congelaría la ventana. Si una lectura anterior sigue esperando, nada.
    pub fn get(&mut self) -> Option<String> {
        let board = self.0.clone();
        if board.try_lock().is_err() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let text = board.lock().ok().and_then(|mut b| b.get_contents().ok());
                let _ = tx.send(text);
            })
            .ok()?;
        rx.recv_timeout(PASTE_WAIT).ok().flatten()
    }

    /// Copia `text` (si una lectura colgada no lo tiene ocupado).
    pub fn set(&mut self, text: &str) {
        if let Ok(mut b) = self.0.try_lock() {
            let _ = b.set_contents(text.to_string());
        }
    }
}
