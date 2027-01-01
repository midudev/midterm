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

use std::io::Read;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

/// Lo que escribe `cmd`, si acaba bien antes de `wait` (pasado ese tiempo se mata). Se lee mientras
/// corre: con más de 64 KiB, la tubería se llena y no acabaría nunca.
///
/// Para lo que se pregunta a otro programa desde el hilo de la ventana, que no puede esperarlo sin
/// fin.
pub fn output_within(cmd: &mut Command, wait: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + wait;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("child-output".into()).stack_size(64 * 1024).spawn(move || {
        let mut buf = Vec::new();
        let _ = tx.send(out.read_to_end(&mut buf).ok().map(|_| buf));
    });
    let text = reader.ok().and_then(|_| rx.recv_timeout(wait).ok().flatten());
    while text.is_some() && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return text.filter(|_| status.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// Lanza `cmd` sin que su salida llegue a la nuestra.
fn launch(mut cmd: Command) {
    spawn_reaped(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    #[cfg(unix)]
    fn reads_more_than_a_pipe_holds() {
        let start = Instant::now();
        let out = output_within(&mut sh("head -c 3000000 /dev/zero"), Duration::from_secs(5)).unwrap();
        assert_eq!(out.len(), 3_000_000);
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(output_within(&mut sh("printf hola"), Duration::from_secs(5)).as_deref(), Some(&b"hola"[..]));
        // Lo que ha escrito uno que acaba con error no vale.
        assert_eq!(output_within(&mut sh("printf no; exit 1"), Duration::from_secs(5)), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_hung_program_is_killed_in_time() {
        let start = Instant::now();
        // Con la salida abierta y con ella cerrada.
        assert_eq!(output_within(&mut sh("exec sleep 30"), Duration::from_millis(200)), None);
        assert_eq!(output_within(&mut sh("exec sleep 30 >/dev/null"), Duration::from_millis(200)), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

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
