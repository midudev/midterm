//! Lo que la app pregunta al sistema y no es de ningún módulo en concreto: ajustes de
//! accesibilidad, idioma, nombre de la máquina, cuánto llevas sin tocar el teclado, cómo se
//! escriben los atajos y si es la app instalada. Un fichero por sistema, con las mismas
//! funciones: cada uno compila solo el suyo (ver docs/linux.md).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;
