//! El portapapeles de Win32 es de la sesión de escritorio, no de cada ventana.
use super::Paste;

#[derive(Default)]
pub struct Clipboard;

impl Clipboard {
    pub fn attach(&self, _el: &winit::event_loop::ActiveEventLoop) {}
    pub fn release(&self) {}

    pub fn set(&self, text: &str) {
        ffi::win32::clipboard::set(text);
    }

    pub fn get(&self) -> String {
        ffi::win32::clipboard::text().unwrap_or_default()
    }

    pub fn paste(&self) -> Paste {
        use ffi::win32::clipboard;
        let files = clipboard::files();
        if !files.is_empty() {
            Paste::Files(files)
        } else if let Some(text) = clipboard::text().filter(|s| !s.is_empty()) {
            Paste::Text(text)
        } else if clipboard::image() {
            Paste::Image
        } else {
            Paste::Empty
        }
    }
}
