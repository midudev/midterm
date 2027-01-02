//! Platform-specific window behavior: titlebar buttons, zooming, open animation, titlebar
//! double-click, and creation attributes. One file per platform with the same functions; each
//! target compiles only its own.

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
pub(super) use desktop::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::*;
