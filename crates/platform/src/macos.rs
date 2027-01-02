//! macOS: LaunchServices `/usr/bin/open` and `~/Library/Application Support`.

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

/// Prevents a relative path starting with `-` from being parsed as an `open` flag.
fn safe_path(path: &Path) -> Cow<'_, Path> {
    if path.to_str().is_some_and(|s| s.starts_with('-')) {
        Cow::Owned(Path::new(".").join(path))
    } else {
        Cow::Borrowed(path)
    }
}

/// Opens a URL or file with the default application.
pub fn open(target: &str) {
    if target.is_empty() || target.starts_with('-') || target.contains(char::is_control) {
        return;
    }
    let mut cmd = Command::new(OPEN);
    cmd.arg(target);
    launch(cmd);
}

/// Opens a text file in the default text editor.
pub fn open_text(path: &Path) {
    let mut cmd = Command::new(OPEN);
    cmd.arg("-t").arg(safe_path(path).as_ref());
    launch(cmd);
}

/// Reveals and selects the file in Finder.
pub fn reveal(path: &Path) {
    let mut cmd = Command::new(OPEN);
    cmd.arg("-R").arg(safe_path(path).as_ref());
    launch(cmd);
}
