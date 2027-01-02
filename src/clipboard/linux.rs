//! Linux: Wayland or X11 clipboard, depending on how the window was opened (on WSLg, Wayland;
//! Windows shares the clipboard with both). Wayland requires the window display connection, so
//! copy/paste is unavailable until the first window opens (`attach`).
//!
//! Text only: files copied in the file manager arrive as their paths, and images are read by
//! each program directly (Claude Code via Ctrl+V, passed straight to the terminal).

use std::cell::RefCell;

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
        if text.is_empty() {
            Paste::Empty
        } else {
            Paste::Text(text)
        }
    }
}
