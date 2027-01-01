//! Linux: carpetas XDG y `xdg-open`. Dentro de WSL (Linux en Windows) no suele haber escritorio
//! de Linux, así que los enlaces y ficheros se abren en Windows (ver `wsl`).

mod wsl;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use wsl::{is_wsl, windows_exe};

use crate::{home_dir, launch};

/// `$XDG_DATA_HOME/midterm` (`~/.local/share/midterm` si no está).
pub fn data_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_DATA_HOME"), ".local/share").join("midterm")
}

/// `$XDG_CACHE_HOME/midterm` (`~/.cache/midterm` si no está).
pub fn cache_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_CACHE_HOME"), ".cache").join("midterm")
}

/// Una carpeta XDG: la de la variable si es absoluta (la especificación manda ignorarla si no) o
/// la de siempre en tu carpeta.
fn xdg_dir(var: Option<std::ffi::OsString>, fallback: &str) -> PathBuf {
    var.map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home_dir().join(fallback))
}

/// ¿Es una URL (`https://…`, `mailto:…`) y no una ruta?
fn is_url(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else { return false };
    scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Dónde se abren las cosas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    /// Un escritorio de Linux, con `xdg-open`.
    Linux,
    /// WSL: en Windows, con `wslview` (del paquete `wslu`) si está.
    Wsl { wslview: bool },
}

fn desktop() -> Desktop {
    if is_wsl() {
        Desktop::Wsl { wslview: in_path("wslview") }
    } else {
        Desktop::Linux
    }
}

/// ¿Hay un programa con este nombre en el `PATH`?
pub fn in_path(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// Abre una URL o un fichero con la app por defecto.
pub fn open(target: &str) {
    launch(open_cmd(target, desktop()));
}

/// Abre un fichero de texto en el editor de texto.
pub fn open_text(path: &Path) {
    launch(open_text_cmd(path, desktop()));
}

/// Enseña el fichero en el gestor de ficheros.
pub fn reveal(path: &Path) {
    launch(reveal_cmd(path, desktop()));
}

fn command<S: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: impl IntoIterator<Item = S>) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

/// Un programa de Windows, por su nombre si no se encuentra (y fallará al lanzarlo).
fn windows(name: &str) -> PathBuf {
    windows_exe(name).unwrap_or_else(|| PathBuf::from(name))
}

fn open_cmd(target: &str, d: Desktop) -> Command {
    match d {
        Desktop::Linux => command("xdg-open", [target]),
        Desktop::Wsl { wslview: true } => command("wslview", [target]),
        Desktop::Wsl { wslview: false } if is_url(target) => command(windows("explorer.exe"), [target]),
        Desktop::Wsl { wslview: false } => command(windows("explorer.exe"), [wsl::windows_path(Path::new(target))]),
    }
}

fn open_text_cmd(path: &Path, d: Desktop) -> Command {
    match d {
        Desktop::Linux => command("xdg-open", [path]),
        // El Bloc de notas está siempre y abre las rutas `\\wsl.localhost\…`; una extensión sin
        // app asociada (`.toml`) haría que Windows preguntara con qué abrirla.
        Desktop::Wsl { .. } => command(windows("notepad.exe"), [wsl::windows_path(path)]),
    }
}

fn reveal_cmd(path: &Path, d: Desktop) -> Command {
    match d {
        // Sin una forma común de seleccionar el fichero: se abre su carpeta.
        Desktop::Linux => {
            let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
            command("xdg-open", [dir])
        },
        Desktop::Wsl { .. } => command(windows("explorer.exe"), [format!("/select,{}", wsl::windows_path(path))]),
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
        assert_eq!(parts(&open_cmd("https://midu.dev", Desktop::Linux)), ["xdg-open", "https://midu.dev"]);
        assert_eq!(parts(&open_text_cmd(Path::new("/home/a/c.toml"), Desktop::Linux)), ["xdg-open", "/home/a/c.toml"]);
        assert_eq!(parts(&reveal_cmd(Path::new("/home/a/c.toml"), Desktop::Linux)), ["xdg-open", "/home/a"]);
        assert_eq!(parts(&reveal_cmd(Path::new("/"), Desktop::Linux)), ["xdg-open", "/"]);
    }

    #[test]
    fn opens_in_windows_inside_wsl() {
        let plain = Desktop::Wsl { wslview: false };
        assert_eq!(parts(&open_cmd("https://midu.dev/?a=1&b=2", plain)), ["explorer.exe", "https://midu.dev/?a=1&b=2"]);
        assert_eq!(parts(&open_cmd("/mnt/c/Users/a/x.pdf", plain)), ["explorer.exe", "C:\\Users\\a\\x.pdf"]);
        assert_eq!(parts(&open_text_cmd(Path::new("/mnt/d/c.toml"), plain)), ["notepad.exe", "D:\\c.toml"]);
        assert_eq!(
            parts(&reveal_cmd(Path::new("/mnt/c/a b/c.txt"), plain)),
            ["explorer.exe", "/select,C:\\a b\\c.txt"]
        );
        let view = Desktop::Wsl { wslview: true };
        assert_eq!(parts(&open_cmd("/home/a/x.pdf", view)), ["wslview", "/home/a/x.pdf"]);
    }

    #[test]
    fn tells_urls_from_paths() {
        assert!(is_url("https://midu.dev") && is_url("mailto:a@b.c") && is_url("vscode://file/x"));
        assert!(!is_url("/home/a/b.txt") && !is_url("notas.txt") && !is_url("C:\\x") && !is_url("a b:c"));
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
