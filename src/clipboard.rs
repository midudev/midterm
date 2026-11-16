//! Portapapeles del sistema con NSPasteboard. No usa pbcopy/pbpaste: dependen de `LANG`, que no
//! existe al abrir la app desde el Dock, y sin él convierten a MacRoman (los acentos se rompían).

use std::path::PathBuf;
use std::process::{Command, Stdio};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSString;

const TEXT: &str = "public.utf8-plain-text";
const FILE_URL: &str = "public.file-url";
/// Tipos que dejan las capturas de pantalla, los navegadores («Copiar imagen») y Vista Previa.
const IMAGES: [&str; 4] = ["public.png", "public.tiff", "public.jpeg", "public.heic"];

/// Qué hay en el portapapeles a la hora de pegar.
pub enum Paste {
    Text(String),
    /// Ficheros copiados en Finder: se pegan sus rutas completas, no solo el nombre.
    Files(Vec<PathBuf>),
    /// Una imagen sin texto: la aplicación (Claude Code, por ejemplo) la lee del portapapeles.
    Image,
    Empty,
}

#[derive(Default)]
pub struct Clipboard;

impl Clipboard {
    pub fn set(&self, text: &str) {
        autoreleasepool(|_| unsafe {
            let pb = general();
            let _: isize = msg_send![&*pb, clearContents];
            let _: bool = msg_send![&*pb, setString: &*NSString::from_str(text), forType: &*NSString::from_str(TEXT)];
        });
    }

    pub fn get(&self) -> String {
        autoreleasepool(|_| unsafe { string(&general(), TEXT) }).unwrap_or_default()
    }

    pub fn paste(&self) -> Paste {
        autoreleasepool(|_| unsafe {
            let pb = general();
            let files = file_paths(&pb);
            if !files.is_empty() {
                return Paste::Files(files);
            }
            if let Some(text) = string(&pb, TEXT).filter(|t| !t.is_empty()) {
                return Paste::Text(text);
            }
            let types: Option<Retained<AnyObject>> = msg_send![&*pb, types];
            let has_image = types.is_some_and(|t| strings(&t).iter().any(|t| IMAGES.contains(&t.as_str())));
            if has_image { Paste::Image } else { Paste::Empty }
        })
    }
}

unsafe fn general() -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSPasteboard), generalPasteboard] }
}

/// `stringForType:` de un NSPasteboard o de un NSPasteboardItem.
unsafe fn string(obj: &AnyObject, ty: &str) -> Option<String> {
    let s: Option<Retained<NSString>> = unsafe { msg_send![obj, stringForType: &*NSString::from_str(ty)] };
    s.map(|s| s.to_string())
}

/// Los elementos de un NSArray de NSString.
unsafe fn strings(array: &AnyObject) -> Vec<String> {
    let n: usize = unsafe { msg_send![array, count] };
    (0..n)
        .map(|i| {
            let s: Retained<NSString> = unsafe { msg_send![array, objectAtIndex: i] };
            s.to_string()
        })
        .collect()
}

/// Rutas de los ficheros copiados (una por elemento del portapapeles que tenga URL de fichero).
unsafe fn file_paths(pb: &AnyObject) -> Vec<PathBuf> {
    let items: Option<Retained<AnyObject>> = unsafe { msg_send![pb, pasteboardItems] };
    let Some(items) = items else { return Vec::new() };
    let n: usize = unsafe { msg_send![&*items, count] };
    (0..n)
        .filter_map(|i| unsafe {
            let item: Retained<AnyObject> = msg_send![&*items, objectAtIndex: i];
            let url = string(&item, FILE_URL)?;
            let url: Option<Retained<AnyObject>> = msg_send![class!(NSURL), URLWithString: &*NSString::from_str(&url)];
            // Finder puede dar URLs de referencia (file:///.file/id=…): `filePathURL` las resuelve.
            let url: Option<Retained<AnyObject>> = msg_send![&*url?, filePathURL];
            let path: Option<Retained<NSString>> = msg_send![&*url?, path];
            Some(PathBuf::from(path?.to_string()))
        })
        .collect()
}

/// Abre una URL o un fichero con la aplicación por defecto.
pub fn open(target: &str) {
    let _ = Command::new("open").arg(target).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
