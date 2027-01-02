//! System dialog for choosing files or a folder. Does not block the event loop: the selection
//! is delivered to `done` (not called if cancelled). One file per platform with the same function.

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
