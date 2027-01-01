//! Portapapeles del sistema: copiar, pegar y qué hay a la hora de pegar. Un fichero por sistema
//! con el mismo `Clipboard`.

use std::path::PathBuf;

/// Codifica la respuesta del terminal tras autorizar una lectura del portapapeles.
pub type Reply = std::sync::Arc<dyn Fn(&str) -> String + Sync + Send>;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Clipboard;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Clipboard;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::Clipboard;

/// Qué hay en el portapapeles a la hora de pegar. En Linux, de momento, solo texto.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum Paste {
    Text(String),
    /// Ficheros copiados en el gestor de ficheros: se pegan sus rutas completas, no solo el nombre.
    Files(Vec<PathBuf>),
    /// Una imagen sin texto: la aplicación (Claude Code, por ejemplo) la lee del portapapeles.
    Image,
    Empty,
}
