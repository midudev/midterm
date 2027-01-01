//! macOS: `open` de LaunchServices y `~/Library/Application Support`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{home_dir, launch};

/// `~/Library/Application Support/midterm`.
pub fn data_dir() -> PathBuf {
    home_dir().join("Library/Application Support/midterm")
}

/// `~/Library/Caches/midterm`.
pub fn cache_dir() -> PathBuf {
    home_dir().join("Library/Caches/midterm")
}

/// Abre una URL o un fichero con la app por defecto.
pub fn open(target: &str) {
    let mut cmd = Command::new("open");
    cmd.arg(target);
    launch(cmd);
}

/// Abre un fichero de texto en el editor de texto por defecto.
pub fn open_text(path: &Path) {
    let mut cmd = Command::new("open");
    cmd.arg("-t").arg(path);
    launch(cmd);
}

/// Enseña el fichero, seleccionado, en el Finder.
pub fn reveal(path: &Path) {
    let mut cmd = Command::new("open");
    cmd.arg("-R").arg(path);
    launch(cmd);
}
