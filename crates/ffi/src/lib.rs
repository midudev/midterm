//! La frontera de midterm con C y Objective-C.
//!
//! Aquí, y solo aquí, va el código `unsafe`: llamadas a funciones de C, mensajes de Objective-C
//! que no tienen versión segura en `objc2`, clases creadas en tiempo de ejecución y memoria que
//! comparten la CPU y la GPU. Cada función pública es segura de llamar: comprueba lo que hace
//! falta (tamaños, nulos, hilo) antes de cruzar al otro lado. midterm tiene
//! `#![forbid(unsafe_code)]`, así que lo que no se pueda hacer con APIs seguras se añade aquí, con
//! su `SAFETY`.

pub mod alloc;
pub mod appkit;
pub mod idle;
pub mod menu;
pub mod metal;
pub mod notify;
pub mod proc;
pub mod quartz;
pub mod quicklook;
pub mod shot;
pub mod speech;
pub mod surface;
pub mod text;
pub mod web;
