//! Linux: Wayland or X11 clipboard, depending on how the window was opened (on WSLg, Wayland;
//! Windows shares the clipboard with both). Wayland requires the window display connection, so
//! copy/paste is unavailable until the first window opens (`attach`).
//!
//! That covers text. For copied files and images it asks `wl-paste` (Wayland) or `xclip` (X11), if
//! installed. The image itself is read by the program it is pasted into.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use super::Paste;

#[derive(Default)]
pub struct Clipboard {
    board: RefCell<Option<ffi::clipboard::Clipboard>>,
}

impl Clipboard {
    /// Connects to the display server clipboard (called when the first window opens).
    pub fn attach(&self, el: &winit::event_loop::ActiveEventLoop) {
        let mut board = self.board.borrow_mut();
        if board.is_none() {
            *board = ffi::clipboard::Clipboard::new(el.owned_display_handle());
        }
    }

    /// Releases it on exit so its worker thread stops while the display connection is still alive.
    pub fn release(&self) {
        self.board.borrow_mut().take();
    }

    pub fn set(&self, text: &str) {
        if let Some(b) = self.board.borrow_mut().as_mut() {
            b.set(text);
        }
    }

    pub fn get(&self) -> String {
        self.board.borrow_mut().as_mut().and_then(|b| b.get()).unwrap_or_default()
    }

    pub fn paste(&self) -> Paste {
        let text = self.get();
        if !text.is_empty() {
            return Paste::Text(text);
        }
        let types = query(None);
        let has = |kind: &str| types.lines().any(|t| t.trim() == kind);
        if has("text/uri-list") {
            let files = files_in(&query(Some("text/uri-list")));
            if !files.is_empty() {
                return Paste::Files(files);
            }
        }
        if ["image/png", "image/jpeg", "image/webp", "image/bmp"].into_iter().any(has) {
            return Paste::Image;
        }
        Paste::Empty
    }
}

/// What the clipboard holds as `kind`, or the list of kinds it offers. Empty if it cannot be known.
fn query(kind: Option<&str>) -> String {
    // The answer comes from the program that copied, which may be hung.
    const WAIT: Duration = Duration::from_secs(1);
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let mut cmd = Command::new(if wayland { "wl-paste" } else { "xclip" });
    match kind {
        Some(kind) if wayland => cmd.args(["--type", kind]),
        None if wayland => cmd.arg("--list-types"),
        kind => cmd.args(["-selection", "clipboard", "-o", "-t", kind.unwrap_or("TARGETS")]),
    };
    let out = platform::output_within(&mut cmd, WAIT).unwrap_or_default();
    String::from_utf8_lossy(&out).into_owned()
}

/// Local files in a `text/uri-list`.
fn files_in(list: &str) -> Vec<PathBuf> {
    list.lines().filter_map(|l| crate::peek::file_url(l.trim()).map(|(path, _)| path)).collect()
}

#[test]
fn copied_files_arrive_as_paths() {
    let list = "# comment\r\nfile:///tmp/mi%20foto.png\r\nhttps://midu.dev/a.png\r\nfile:///tmp/b\r\n";
    assert_eq!(files_in(list), [PathBuf::from("/tmp/mi foto.png"), PathBuf::from("/tmp/b")]);
}
