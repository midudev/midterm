//! Linux clipboard: on Wayland uses `wl-paste`/`wl-copy` when available (a separate process with
//! its own Wayland connection that can be killed if `PASTE_WAIT` expires); otherwise falls back to
//! `copypasta`, which borrows winit's `wl_display` and keeps it open as long as needed. On X11,
//! uses `x11-clipboard`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use copypasta::ClipboardProvider;
use platform::output_within;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

/// Maximum time to wait on the clipboard owner when pasting.
const PASTE_WAIT: Duration = Duration::from_secs(2);

enum Backend {
    /// External process (`wl-paste`/`wl-copy`): independent Wayland connection, no `wl_display` borrow.
    WlClipboard,
    /// `copypasta` (`smithay-clipboard` on Wayland or `x11-clipboard` on X11).
    Provider(Arc<Mutex<Board>>),
}

/// Dropped in declaration order: the clipboard joins its thread before its display connection can
/// close. If a read is stuck on exit, both stay alive with it.
struct Board {
    provider: Box<dyn ClipboardProvider>,
    _display: Option<Box<dyn Send>>,
}

pub struct Clipboard(Backend);

fn has_exe(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .any(|d| std::fs::metadata(d.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

impl Clipboard {
    /// Clipboard for `display`'s display server. Returns `None` if it cannot be opened.
    ///
    /// `display` must keep the connection open as long as it is alive, even after the event loop
    /// ends: on Wayland, `smithay-clipboard` uses it from another thread.
    pub fn new(display: impl HasDisplayHandle + Send + 'static) -> Option<Clipboard> {
        match display.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(h) => {
                if has_exe("wl-paste") && has_exe("wl-copy") {
                    return Some(Clipboard(Backend::WlClipboard));
                }
                // SAFETY: `h.display` is `display`'s `wl_display`, stored in the same `Board` and
                // dropped after the clipboard (and its thread, which it joins).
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

    /// Clipboard text, if received within `PASTE_WAIT`.
    pub fn get(&mut self) -> Option<String> {
        match &mut self.0 {
            Backend::WlClipboard => {
                // Any text MIME type: without this, a copied image would be fetched in full.
                let out = output_within(Command::new("wl-paste").args(["--no-newline", "--type", "text"]), PASTE_WAIT)?;
                String::from_utf8(out).ok()
            },
            Backend::Provider(board) => {
                // Busy with a previous read that hasn't finished yet.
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

    /// Copies `text` (unless a stalled read is currently holding the lock).
    pub fn set(&mut self, text: &str) {
        match &mut self.0 {
            Backend::WlClipboard => {
                if let Ok(mut child) =
                    Command::new("wl-copy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
                {
                    // On another thread: for large payloads, writing blocks until `wl-copy` reads it.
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
    use std::time::Instant;

    /// A clipboard that blocks until released and records the drop order.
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
        // Dropping while a read is in flight does not block, nor does it close the display underneath it.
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
