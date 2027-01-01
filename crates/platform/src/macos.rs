//! macOS: `/usr/bin/open` de LaunchServices y `~/Library/Application Support`.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{home_dir, launch};

const OPEN: &str = "/usr/bin/open";

/// `~/Library/Application Support/midterm`.
pub fn data_dir() -> PathBuf {
    home_dir().join("Library/Application Support/midterm")
}

/// `~/Library/Caches/midterm`.
pub fn cache_dir() -> PathBuf {
    home_dir().join("Library/Caches/midterm")
}

/// Evita que una ruta relativa que empiece por `-` se interprete como opción de `open`.
fn safe_path(path: &Path) -> Cow<'_, Path> {
    if path.to_str().is_some_and(|s| s.starts_with('-')) {
        Cow::Owned(Path::new(".").join(path))
    } else {
        Cow::Borrowed(path)
    }
}

/// Abre una URL o un fichero con la app por defecto.
pub fn open(target: &str) {
    if target.is_empty() || target.starts_with('-') || target.contains(char::is_control) {
        return;
    }
    let mut cmd = Command::new(OPEN);
    cmd.arg(target);
    launch(cmd);
}

/// Abre un fichero de texto en el editor de texto por defecto.
pub fn open_text(path: &Path) {
    let mut cmd = Command::new(OPEN);
    cmd.arg("-t").arg(safe_path(path).as_ref());
    launch(cmd);
}

/// Enseña el fichero, seleccionado, en el Finder.
pub fn reveal(path: &Path) {
    let mut cmd = Command::new(OPEN);
    cmd.arg("-R").arg(safe_path(path).as_ref());
    launch(cmd);
}
