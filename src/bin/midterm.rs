//! The executable: injects the version and delegates everything else to the library (`src/lib.rs`).
//! When cutting a release that only bumps the version, only this file recompiles and the rest is reused.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

/// Read from `[package.metadata]`. Putting it in `[package]` would change the library crate's
/// metadata hash on every version bump and force a full rebuild.
const VERSION: &str = {
    let toml = include_str!("../../Cargo.toml");
    let mut start = 0;
    while !matches!(
        toml.as_bytes().split_at(start).1,
        [b'\n', b'v', b'e', b'r', b's', b'i', b'o', b'n', b' ', b'=', b' ', b'"', ..]
    ) {
        start += 1;
    }
    start += 12;
    let mut end = start;
    while toml.as_bytes()[end] != b'"' {
        end += 1;
    }
    toml.split_at(end).0.split_at(start).1
};

fn main() {
    midterm_app::run(VERSION);
}
