//! El ejecutable: pone la versión y lo demás es la biblioteca (`src/lib.rs`). Así, al sacar una
//! release, que solo cambia la versión, se compila este fichero y se reutiliza todo el resto.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

/// La de `[package.metadata]`. En `[package]` cambiaría el identificador de la biblioteca en cada
/// versión, y habría que volver a compilarla.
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
