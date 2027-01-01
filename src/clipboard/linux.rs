//! Linux: el portapapeles de Wayland o el de X11, según con qué se ha abierto la ventana (en
//! WSLg, Wayland; Windows lo comparte con los dos). En Wayland hace falta la conexión de las
//! ventanas, así que hasta que se abre la primera (`attach`) no se puede copiar ni pegar.
//!
//! Solo texto: los ficheros copiados en el gestor de ficheros llegan como sus rutas, y las
//! imágenes las lee cada programa (Claude Code con Ctrl+V, que pasa tal cual a la terminal).

use std::cell::RefCell;

use super::Paste;

#[derive(Default)]
pub struct Clipboard {
    board: RefCell<Option<ffi::clipboard::Clipboard>>,
}

impl Clipboard {
    /// Conecta con el portapapeles del servidor gráfico (al abrir la primera ventana).
    pub fn attach(&self, el: &winit::event_loop::ActiveEventLoop) {
        let mut board = self.board.borrow_mut();
        if board.is_none() {
            *board = ffi::clipboard::Clipboard::new(el.owned_display_handle());
        }
    }

    /// Lo suelta al salir, para que su hilo acabe con la conexión todavía en marcha.
    pub fn release(&self) {
        self.board.borrow_mut().take();
    }

    pub fn set(&self, text: &str) {
        if let Some(b) = self.board.borrow_mut().as_mut() {
            b.set(text);
        }
    }

    pub fn get(&self) -> String {
        self.board.borrow_mut().as_mut().and_then(|b| b.get()).unwrap_or_default()
    }

    pub fn paste(&self) -> Paste {
        let text = self.get();
        if text.is_empty() {
            Paste::Empty
        } else {
            Paste::Text(text)
        }
    }
}
