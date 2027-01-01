//! El portapapeles de Linux: en Wayland usa `wl-paste`/`wl-copy` si están disponibles (proceso
//! propio con su conexión Wayland, que se puede matar al vencer `PASTE_WAIT`) y, si no,
//! `copypasta`, que usa el `wl_display` de winit y lo mantiene abierto mientras lo necesite. En
//! X11, `x11-clipboard`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use copypasta::ClipboardProvider;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

/// Lo más que espera pegar al programa dueño del portapapeles.
const PASTE_WAIT: Duration = Duration::from_secs(2);

enum Backend {
    /// Proceso externo (`wl-paste`/`wl-copy`): conexión Wayland independiente, sin prestar `wl_display`.
    WlClipboard,
    /// `copypasta` (`smithay-clipboard` en Wayland o `x11-clipboard` en X11).
    Provider(Arc<Mutex<Board>>),
}

/// Se sueltan en este orden: el portapapeles cierra su hilo antes de que se pueda cerrar la
/// conexión que usa. Si hay una lectura colgada al salir, los dos se quedan con ella.
struct Board {
    provider: Box<dyn ClipboardProvider>,
    _display: Option<Box<dyn Send>>,
}

pub struct Clipboard(Backend);

/// Lo que escribe `cmd`, si acaba bien antes de `wait` (pasado ese tiempo se mata). Se lee mientras
/// corre: con más de 64 KiB, la tubería se llena y no acabaría nunca.
fn output_within(cmd: &mut Command, wait: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + wait;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new().name("wl-paste".into()).stack_size(64 * 1024).spawn(move || {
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

fn has_exe(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).filter(|d| d.is_absolute()).any(|d| {
        std::fs::metadata(d.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

impl Clipboard {
    /// El portapapeles del servidor gráfico de `display`. `None` si no se puede abrir.
    ///
    /// `display` tiene que mantener abierta la conexión mientras exista, también cuando ya ha
    /// acabado el bucle de eventos: en Wayland, `smithay-clipboard` la usa desde otro hilo.
    pub fn new(display: impl HasDisplayHandle + Send + 'static) -> Option<Clipboard> {
        match display.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(h) => {
                if has_exe("wl-paste") && has_exe("wl-copy") {
                    return Some(Clipboard(Backend::WlClipboard));
                }
                // SAFETY: `h.display` es el `wl_display` de `display`, que va en el mismo `Board` y se
                // suelta después que el portapapeles (y que su hilo, al que espera).
                let (_, clipboard) =
                    unsafe { copypasta::wayland_clipboard::create_clipboards_from_external(h.display.as_ptr()) };
                Some(Self::provider(clipboard, Some(Box::new(display))))
            },
            _ => {
                let x11 = copypasta::x11_clipboard::X11ClipboardContext::<copypasta::x11_clipboard::Clipboard>::new();
                Some(Self::provider(x11.ok()?, None))
            },
        }
    }

    fn provider(provider: impl ClipboardProvider + 'static, display: Option<Box<dyn Send>>) -> Clipboard {
        Clipboard(Backend::Provider(Arc::new(Mutex::new(Board { provider: Box::new(provider), _display: display }))))
    }

    /// El texto del portapapeles, si llega en `PASTE_WAIT`.
    pub fn get(&mut self) -> Option<String> {
        match &mut self.0 {
            Backend::WlClipboard => {
                // Cualquier tipo de texto: con una imagen copiada, sin esto la traería entera.
                let out = output_within(Command::new("wl-paste").args(["--no-newline", "--type", "text"]), PASTE_WAIT)?;
                String::from_utf8(out).ok()
            },
            Backend::Provider(board) => {
                // Ocupado con una lectura anterior que no ha acabado.
                if board.try_lock().is_err() {
                    return None;
                }
                let board = board.clone();
                let (tx, rx) = mpsc::channel();
                std::thread::Builder::new()
                    .name("clipboard".into())
                    .spawn(move || {
                        let text = board.lock().ok().and_then(|mut b| b.provider.get_contents().ok());
                        let _ = tx.send(text);
                    })
                    .ok()?;
                rx.recv_timeout(PASTE_WAIT).ok().flatten()
            },
        }
    }

    /// Copia `text` (si una lectura colgada no lo tiene ocupado).
    pub fn set(&mut self, text: &str) {
        match &mut self.0 {
            Backend::WlClipboard => {
                if let Ok(mut child) = Command::new("wl-copy")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    // En otro hilo: con mucho texto, escribir espera a que `wl-copy` lo lea.
                    let text = text.to_string();
                    let _ = std::thread::Builder::new().name("wl-copy".into()).stack_size(64 * 1024).spawn(move || {
                        if let Some(mut stdin) = child.stdin.take() {
                            let _ = stdin.write_all(text.as_bytes());
                        }
                        child.wait()
                    });
                }
            },
            Backend::Provider(board) => {
                if let Ok(mut b) = board.try_lock() {
                    let _ = b.provider.set_contents(text.to_string());
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn reads_more_than_a_pipe_holds() {
        let start = Instant::now();
        let out = output_within(&mut sh("head -c 3000000 /dev/zero"), Duration::from_secs(5)).unwrap();
        assert_eq!(out.len(), 3_000_000);
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(output_within(&mut sh("printf hola"), Duration::from_secs(5)).as_deref(), Some(&b"hola"[..]));
        // Sin texto que pegar, `wl-paste` acaba con error.
        assert_eq!(output_within(&mut sh("printf no; exit 1"), Duration::from_secs(5)), None);
    }

    #[test]
    fn a_hung_program_is_killed_in_time() {
        let start = Instant::now();
        // Con la salida abierta y con ella cerrada.
        assert_eq!(output_within(&mut sh("exec sleep 30"), Duration::from_millis(200)), None);
        assert_eq!(output_within(&mut sh("exec sleep 30 >/dev/null"), Duration::from_millis(200)), None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// Un portapapeles que no responde hasta que se le deja, y apunta en qué orden se suelta todo.
    struct Slow(mpsc::Receiver<()>, mpsc::Sender<&'static str>);
    struct Display(mpsc::Sender<&'static str>);

    impl ClipboardProvider for Slow {
        fn get_contents(&mut self) -> Result<String, Box<dyn std::error::Error + Send + Sync + 'static>> {
            let _ = self.0.recv();
            Ok("tarde".into())
        }
        fn set_contents(&mut self, _: String) -> Result<(), Box<dyn std::error::Error + Send + Sync + 'static>> {
            Ok(())
        }
    }

    impl Drop for Slow {
        fn drop(&mut self) {
            let _ = self.1.send("portapapeles");
        }
    }

    impl Drop for Display {
        fn drop(&mut self) {
            let _ = self.0.send("conexión");
        }
    }

    #[test]
    fn a_pending_read_keeps_the_connection_open_after_closing() {
        let (answer, wait) = mpsc::channel();
        let (tx, dropped) = mpsc::channel();
        let mut board = Clipboard::provider(Slow(wait, tx.clone()), Some(Box::new(Display(tx))));
        assert_eq!(board.get(), None);
        // Al salir con la lectura a medias no se espera, pero tampoco se cierra nada bajo ella.
        let start = Instant::now();
        drop(board);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(dropped.recv_timeout(Duration::from_millis(100)).is_err());
        answer.send(()).unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(dropped.recv_timeout(wait), Ok("portapapeles"));
        assert_eq!(dropped.recv_timeout(wait), Ok("conexión"));
    }
}
