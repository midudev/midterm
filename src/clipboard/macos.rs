//! macOS: NSPasteboard. No usa pbcopy/pbpaste: dependen de `LANG`, que no existe al abrir la app
//! desde el Dock, y sin él convierten a MacRoman (los acentos se rompían).

use std::path::PathBuf;

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSString, NSURL};

use super::Paste;

const TEXT: &str = "public.utf8-plain-text";
const FILE_URL: &str = "public.file-url";
/// Tipos que dejan las capturas de pantalla, los navegadores («Copiar imagen») y Vista Previa.
const IMAGES: [&str; 4] = ["public.png", "public.tiff", "public.jpeg", "public.heic"];

#[derive(Default)]
pub struct Clipboard;

impl Clipboard {
    /// macOS no necesita la ventana: el portapapeles es del sistema.
    pub fn attach(&self, _el: &winit::event_loop::ActiveEventLoop) {}

    pub fn release(&self) {}

    pub fn set(&self, text: &str) {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            pb.setString_forType(&NSString::from_str(text), &NSString::from_str(TEXT));
        });
    }

    pub fn get(&self) -> String {
        autoreleasepool(|_| string(&NSPasteboard::generalPasteboard(), TEXT)).unwrap_or_default()
    }

    pub fn paste(&self) -> Paste {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            let files = file_paths(&pb);
            if !files.is_empty() {
                return Paste::Files(files);
            }
            if let Some(text) = string(&pb, TEXT).filter(|t| !t.is_empty()) {
                return Paste::Text(text);
            }
            let has_image = pb.types().is_some_and(|t| t.iter().any(|t| IMAGES.contains(&t.to_string().as_str())));
            if has_image {
                Paste::Image
            } else {
                Paste::Empty
            }
        })
    }
}

/// `stringForType:` del portapapeles.
fn string(pb: &NSPasteboard, ty: &str) -> Option<String> {
    pb.stringForType(&NSString::from_str(ty)).map(|s| s.to_string())
}

/// Ruta del fichero de un elemento del portapapeles que tenga URL de fichero.
fn file_path(item: &NSPasteboardItem) -> Option<PathBuf> {
    let url = item.stringForType(&NSString::from_str(FILE_URL))?;
    // Finder puede dar URLs de referencia (file:///.file/id=…): `filePathURL` las resuelve.
    let path = NSURL::URLWithString(&url)?.filePathURL()?.path()?;
    Some(PathBuf::from(path.to_string()))
}

/// Rutas de los ficheros copiados (una por elemento del portapapeles que tenga URL de fichero).
fn file_paths(pb: &NSPasteboard) -> Vec<PathBuf> {
    pb.pasteboardItems().map(|items| items.iter().filter_map(|i| file_path(&i)).collect()).unwrap_or_default()
}
