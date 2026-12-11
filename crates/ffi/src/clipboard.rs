//! El portapapeles de Linux con copypasta (lo que usa Alacritty): smithay-clipboard en Wayland,
//! que necesita la conexión de la ventana, y x11-clipboard en X11.

use copypasta::ClipboardProvider;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

pub struct Clipboard(Box<dyn ClipboardProvider>);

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
                Some(Clipboard(Box::new(clipboard)))
            },
            _ => {
                let x11 = copypasta::x11_clipboard::X11ClipboardContext::<copypasta::x11_clipboard::Clipboard>::new();
                Some(Clipboard(Box::new(x11.ok()?)))
            },
        }
    }

    pub fn get(&mut self) -> Option<String> {
        self.0.get_contents().ok()
    }

    pub fn set(&mut self, text: &str) {
        let _ = self.0.set_contents(text.to_string());
    }
}
