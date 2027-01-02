//! The system memory allocator, the same one Rust uses by default.
//!
//! Without declaring it, rustc generates its functions when compiling `midterm`, mangled under that
//! crate. Because almost every dependency calls them, half of them had to be re-optimized on every
//! change (`target/lto-cache`, see .github/workflows/packages.yml). In a crate that does not change,
//! they do not.
#![forbid(unsafe_code)]

#[global_allocator]
static SYSTEM: std::alloc::System = std::alloc::System;
