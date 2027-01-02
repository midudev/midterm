//! El reservador de memoria del sistema, el mismo que Rust usa de serie.
//!
//! Sin declararlo, rustc genera sus funciones al compilar `midterm`, con un nombre propio de ese
//! crate. Como las usan casi todas las dependencias, obligaba a optimizar de nuevo la mitad de ellas
//! en cada cambio (`target/lto-cache`, ver .github/workflows/packages.yml). Desde un crate que no
//! cambia, no.
#![forbid(unsafe_code)]

#[global_allocator]
static SYSTEM: std::alloc::System = std::alloc::System;
