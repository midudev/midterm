//! Lo que cambia de un sistema a otro y no necesita `unsafe` (eso va en `ffi`).
//!
//! La interfaz es la misma en todos los sistemas. Cada uno tiene su versión en su fichero
//! (`macos.rs`, `linux.rs`) y solo se compila la suya: en Linux no existe nada de macOS y al
//! revés. Para añadir algo, se pone con la misma firma en todos; lo que sea igual en todos (como
//! `spawn_reaped`) va aquí.
//!
//! - `data_dir`: dónde guarda midterm sus datos (sesión, estadísticas…).
//! - `open`, `open_text`, `reveal`: abrir una URL o un fichero con su app, abrir un fichero de
//!   texto en el editor y enseñar un fichero en el gestor de ficheros.

#![forbid(unsafe_code)]

#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

/// Tu carpeta de usuario (`HOME`).
#[cfg(unix)]
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Lanza `cmd` sin esperarlo y lo recoge al terminar en otro hilo: soltar el `Child` sin `wait`
/// deja un proceso zombi hasta que se cierra la app. Devuelve su pid.
pub fn spawn_reaped(cmd: &mut Command) -> Option<u32> {
    let mut child = cmd.spawn().ok()?;
    let pid = child.id();
    let _ = std::thread::Builder::new().name("reap".into()).stack_size(64 * 1024).spawn(move || child.wait());
    Some(pid)
}

/// Lanza `cmd` sin que su salida llegue a la nuestra.
fn launch(mut cmd: Command) {
    spawn_reaped(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    #[test]
    #[cfg(unix)]
    fn spawn_reaped_leaves_no_zombie() {
        let pid = spawn_reaped(&mut Command::new("true")).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        // Un zombi sigue en `/proc` o para `ps`; recogido, ya no.
        let alive = || {
            Command::new("ps").args(["-p", &pid.to_string()]).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
        };
        while alive() {
            assert!(Instant::now() < until, "el proceso {pid} no se ha recogido");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn data_dir_is_ours() {
        let d = data_dir();
        assert!(d.is_absolute() && d.ends_with("midterm"));
        let c = cache_dir();
        assert!(c.is_absolute());
    }
}
