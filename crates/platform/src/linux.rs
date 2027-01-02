//! Linux: XDG directories and `xdg-open`. Inside WSL (Linux on Windows) there is usually no
//! Linux desktop, so links and files are opened in Windows (see `wsl`).

mod wsl;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use wsl::{is_wsl, windows_exe};

use crate::{home_dir, launch};

/// `$XDG_DATA_HOME/midterm` (`~/.local/share/midterm` if unset).
pub fn data_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_DATA_HOME"), ".local/share").join("midterm")
}

/// `$XDG_CACHE_HOME/midterm` (`~/.cache/midterm` if unset).
pub fn cache_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_CACHE_HOME"), ".cache").join("midterm")
}

/// Resolves an XDG directory: uses the env var if absolute (the spec requires ignoring relative
/// paths), otherwise falls back to the default path under the home directory.
fn xdg_dir(var: Option<std::ffi::OsString>, fallback: &str) -> PathBuf {
    var.map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home_dir().join(fallback))
}

/// Whether `target` is an allowed web or mail URL (no whitespace, control chars, or unsafe metacharacters).
fn safe_url(target: &str) -> bool {
    let scheme_ok = ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| target.len() > s.len() && target.as_bytes()[..s.len()].eq_ignore_ascii_case(s.as_bytes()));
    scheme_ok && target.chars().all(|c| !c.is_whitespace() && !c.is_control() && !"\"'<>`{}|^\\$;".contains(c))
}

/// Where links and files are opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    /// A Linux desktop, using `xdg-open`.
    Linux,
    /// WSL: open on Windows, using `wslview` (from `wslu`) if available.
    Wsl { wslview: bool },
}

fn desktop() -> Desktop {
    if is_wsl() {
        Desktop::Wsl { wslview: in_path("wslview") }
    } else {
        Desktop::Linux
    }
}

/// Checks whether an executable with this name exists in an absolute `PATH` directory.
pub fn in_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if program.is_empty() || program.contains('/') {
        return false;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).filter(|dir| dir.is_absolute()).any(|dir| {
        std::fs::metadata(dir.join(program)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Opens a URL or file with the default application.
pub fn open(target: &str) {
    if let Some(cmd) = open_cmd(target, desktop()) {
        launch(cmd);
    }
}

/// Opens a text file in the default text editor.
pub fn open_text(path: &Path) {
    if let Some(cmd) = open_text_cmd(path, desktop()) {
        launch(cmd);
    }
}

/// Reveals the file in the file manager.
pub fn reveal(path: &Path) {
    if let Some(cmd) = reveal_cmd(path, desktop()) {
        launch(cmd);
    }
}

fn command<S: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: impl IntoIterator<Item = S>) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

/// Resolves a Windows executable, falling back to its bare name if not found (which will fail on spawn).
fn windows(name: &str) -> PathBuf {
    windows_exe(name).unwrap_or_else(|| PathBuf::from(name))
}

fn safe_local_path(target: &str) -> bool {
    target.starts_with('/') && !target.contains(char::is_control)
}

fn open_cmd(target: &str, d: Desktop) -> Option<Command> {
    if safe_url(target) {
        return match d {
            Desktop::Linux => Some(command("xdg-open", [target])),
            // Avoid passing untrusted URLs through the `wslview` bash wrapper: invoke explorer.exe
            // directly as long as there are no commas (which Explorer treats as option separators).
            Desktop::Wsl { .. } if !target.contains(',') => Some(command(windows("explorer.exe"), [target])),
            Desktop::Wsl { .. } => Some(command(windows("explorer.exe"), [target.replace(',', "%2C")])),
        };
    }
    if !safe_local_path(target) {
        return None;
    }
    match d {
        Desktop::Linux => Some(command("xdg-open", [target])),
        Desktop::Wsl { wslview: true } => Some(command("wslview", [target])),
        Desktop::Wsl { wslview: false } => {
            let win = wsl::windows_path(Path::new(target))?;
            (!win.contains(',')).then(|| command(windows("explorer.exe"), [win]))
        },
    }
}

fn open_text_cmd(path: &Path, d: Desktop) -> Option<Command> {
    if !path.is_absolute() || path.to_string_lossy().contains(char::is_control) {
        return None;
    }
    match d {
        Desktop::Linux => Some(command("xdg-open", [path])),
        // Notepad is always available and opens `\\wsl.localhost\…` paths; an unassociated
        // extension (like `.toml`) would make Windows prompt for which app to use.
        Desktop::Wsl { .. } => Some(command(windows("notepad.exe"), [wsl::windows_path(path)?])),
    }
}

fn reveal_cmd(path: &Path, d: Desktop) -> Option<Command> {
    if !path.is_absolute() || path.to_string_lossy().contains(char::is_control) {
        return None;
    }
    match d {
        // No standard cross-desktop way to select a file: open its parent directory instead.
        Desktop::Linux => {
            let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
            Some(command("xdg-open", [dir]))
        },
        Desktop::Wsl { .. } => {
            let win = wsl::windows_path(path)?;
            // `explorer.exe` splits arguments on `,`: if the path contains a comma or `\` inside
            // a Linux path component, open its parent directory instead of passing `/select,`.
            if path.to_string_lossy().contains([',', '\\']) {
                let parent = path.parent().filter(|p| !p.to_string_lossy().contains([',', '\\']))?;
                return Some(command(windows("explorer.exe"), [wsl::windows_path(parent)?]));
            }
            Some(command(windows("explorer.exe"), ["/select,".to_string(), win]))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(cmd: &Command) -> Vec<String> {
        let args = cmd.get_args().map(|a| a.to_string_lossy().into_owned());
        std::iter::once(cmd.get_program().to_string_lossy().into_owned()).chain(args).collect()
    }

    #[test]
    fn opens_with_xdg_open_on_a_linux_desktop() {
        assert_eq!(parts(&open_cmd("https://midu.dev", Desktop::Linux).unwrap()), ["xdg-open", "https://midu.dev"]);
        assert_eq!(
            parts(&open_text_cmd(Path::new("/home/a/c.toml"), Desktop::Linux).unwrap()),
            ["xdg-open", "/home/a/c.toml"]
        );
        assert_eq!(parts(&reveal_cmd(Path::new("/home/a/c.toml"), Desktop::Linux).unwrap()), ["xdg-open", "/home/a"]);
        assert_eq!(parts(&reveal_cmd(Path::new("/"), Desktop::Linux).unwrap()), ["xdg-open", "/"]);
    }

    #[test]
    fn opens_in_windows_inside_wsl() {
        let plain = Desktop::Wsl { wslview: false };
        let url = "https://midu.dev/?a=1&b=2";
        assert_eq!(parts(&open_cmd(url, plain).unwrap()), ["explorer.exe", url]);
        assert_eq!(parts(&open_cmd(url, Desktop::Linux).unwrap()), ["xdg-open", url]);
        assert_eq!(
            parts(&open_cmd("https://midu.dev/a,b", plain).unwrap()),
            ["explorer.exe", "https://midu.dev/a%2Cb"]
        );
        assert_eq!(parts(&open_cmd("/mnt/c/Users/a/x.pdf", plain).unwrap()), ["explorer.exe", "C:\\Users\\a\\x.pdf"]);
        assert_eq!(parts(&open_text_cmd(Path::new("/mnt/d/c.toml"), plain).unwrap()), ["notepad.exe", "D:\\c.toml"]);
        assert_eq!(
            parts(&reveal_cmd(Path::new("/mnt/c/a b/c.txt"), plain).unwrap()),
            ["explorer.exe", "/select,", "C:\\a b\\c.txt"]
        );
        let view = Desktop::Wsl { wslview: true };
        assert_eq!(parts(&open_cmd("/home/a/x.pdf", view).unwrap()), ["wslview", "/home/a/x.pdf"]);
        assert!(open_cmd("file:///etc/passwd", plain).is_none());
        assert!(open_cmd("-option", Desktop::Linux).is_none());
    }

    #[test]
    fn validates_safe_urls() {
        assert!(safe_url("https://midu.dev") && safe_url("mailto:a@b.c"));
        assert!(!safe_url("vscode://file/x") && !safe_url("file:///etc/passwd") && !safe_url("https://a b"));
    }

    #[test]
    fn xdg_dirs_must_be_absolute() {
        assert_eq!(xdg_dir(Some("/x/data".into()), ".local/share"), PathBuf::from("/x/data"));
        assert_eq!(xdg_dir(Some("rel".into()), ".local/share"), home_dir().join(".local/share"));
        assert_eq!(xdg_dir(None, ".local/share"), home_dir().join(".local/share"));
    }

    #[test]
    fn finds_programs_in_path() {
        assert!(in_path("sh"));
        assert!(!in_path("midterm-no-existe"));
    }
}
