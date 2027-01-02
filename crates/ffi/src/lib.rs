//! midterm's boundary with C and Objective-C.
//!
//! All `unsafe` code lives here and nowhere else: C function calls, Objective-C message sends
//! without safe wrappers in `objc2`, runtime-defined classes, and memory shared between CPU and
//! GPU. Every public function is safe to call: it validates preconditions (sizes, nulls, thread)
//! before crossing the FFI boundary. midterm enables `#![forbid(unsafe_code)]`, so anything that
//! cannot be expressed with safe APIs belongs here with a `SAFETY` comment.
//!
//! Each platform compiles only its own modules: Apple modules use `#[cfg(target_os = "macos")]`,
//! and cross-platform ones (`proc`) expose a common interface backed by per-OS implementations
//! (`proc/macos.rs`, `proc/linux.rs`), compiling only the current target's file.

// All platforms.
pub mod alloc;
pub mod proc;

#[cfg(windows)]
pub mod win32;

// Linux only: counterparts to what AppKit provides on macOS.
#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod font;

// macOS only: AppKit, Metal, Core Animation, WebKit, speech…
#[cfg(target_os = "macos")]
pub mod appkit;
#[cfg(target_os = "macos")]
pub mod idle;
#[cfg(target_os = "macos")]
pub mod menu;
#[cfg(target_os = "macos")]
pub mod metal;
#[cfg(target_os = "macos")]
pub mod notify;
#[cfg(target_os = "macos")]
pub mod quartz;
#[cfg(target_os = "macos")]
pub mod quicklook;
#[cfg(target_os = "macos")]
pub mod shot;
#[cfg(target_os = "macos")]
pub mod speech;
#[cfg(target_os = "macos")]
pub mod surface;
#[cfg(target_os = "macos")]
pub mod text;
#[cfg(target_os = "macos")]
pub mod web;
