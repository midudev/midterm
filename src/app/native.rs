//! Lo que la ventana hace distinto en cada sistema: los botones de la barra de título, ampliar,
//! la animación al abrirla, el doble clic en la barra y las opciones con que se crea. Un fichero
//! por sistema con las mismas funciones; cada uno compila solo el suyo.

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
pub(super) use desktop::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::*;
