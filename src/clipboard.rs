//! Portapapeles del sistema con NSPasteboard. No usa pbcopy/pbpaste: dependen de `LANG`, que no
//! existe al abrir la app desde el Dock, y sin él convierten a MacRoman (los acentos se rompían).

use std::path::PathBuf;
use std::process::{Command, Stdio};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSString, NSURL};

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
            if has_image { Paste::Image } else { Paste::Empty }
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

/// Abre una URL o un fichero con la aplicación por defecto.
pub fn open(target: &str) {
    spawn_reaped(Command::new("open").arg(target).stdout(Stdio::null()).stderr(Stdio::null()));
}

/// Lanza `cmd` sin esperarlo y lo recoge al terminar en otro hilo: soltar el `Child` sin `wait`
/// deja un proceso zombi hasta que se cierra la app. Devuelve su pid.
pub fn spawn_reaped(cmd: &mut Command) -> Option<u32> {
    let mut child = cmd.spawn().ok()?;
    let pid = child.id();
    let _ = std::thread::Builder::new().name("reap".into()).stack_size(64 * 1024).spawn(move || child.wait());
    Some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn spawn_reaped_leaves_no_zombie() {
        let pid = spawn_reaped(&mut Command::new("/usr/bin/true")).unwrap() as i32;
        let until = Instant::now() + Duration::from_secs(5);
        // Un zombi sigue existiendo para `kill(pid, 0)`; recogido, ya no.
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        while rustix::process::test_kill_process(pid).is_ok() {
            assert!(Instant::now() < until, "el proceso {pid} no se ha recogido");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
