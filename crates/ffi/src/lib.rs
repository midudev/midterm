//! La frontera de midterm con C y Objective-C.
//!
//! Aquí, y solo aquí, va el código `unsafe`: llamadas a funciones de C, mensajes de Objective-C
//! que no tienen versión segura en `objc2`, clases creadas en tiempo de ejecución y memoria que
//! comparten la CPU y la GPU. Cada función pública es segura de llamar: comprueba lo que hace
//! falta (tamaños, nulos, hilo) antes de cruzar al otro lado. midterm tiene
//! `#![forbid(unsafe_code)]`, así que lo que no se pueda hacer con APIs seguras se añade aquí, con
//! su `SAFETY`.
//!
//! Cada sistema compila solo sus módulos: los de Apple llevan `#[cfg(target_os = "macos")]`, y
//! los que existen en todos (`proc`) tienen una interfaz común y una versión por sistema en su
//! carpeta (`proc/macos.rs`, `proc/linux.rs`), de la que solo se compila la del sistema.

// En todos los sistemas.
pub mod alloc;
pub mod proc;

#[cfg(windows)]
pub mod win32;

// Solo en Linux: lo que en macOS da AppKit.
#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod font;

// Solo en macOS: AppKit, Metal, Core Animation, WebKit, el habla…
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
