//! System clipboard: copy, paste, and inspecting what is ready to paste. One file per platform
//! exposing the same `Clipboard` type.

use std::path::PathBuf;

/// Encodes the terminal response after authorizing a clipboard read.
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

/// What is on the clipboard when pasting. On Linux, text only for now.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum Paste {
    Text(String),
    /// Files copied in the file manager: pasted as full paths, not just names.
    Files(Vec<PathBuf>),
    /// An image without text: the application (e.g. Claude Code) reads it from the clipboard.
    Image,
    Empty,
}
