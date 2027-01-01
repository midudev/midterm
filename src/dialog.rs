//! El diálogo del sistema para elegir ficheros o una carpeta. No bloquea el bucle de eventos: lo
//! elegido llega a `done` (nada si se cancela). Un fichero por sistema con la misma función.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::pick;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::pick;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::pick;
