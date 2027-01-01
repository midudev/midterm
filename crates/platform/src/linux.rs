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

/// ¿Es una URL web o correo permitida (sin espacios, controles ni metacaracteres peligrosos)?
fn safe_url(target: &str) -> bool {
    let scheme_ok = ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| target.len() > s.len() && target.as_bytes()[..s.len()].eq_ignore_ascii_case(s.as_bytes()));
    scheme_ok && target.chars().all(|c| !c.is_whitespace() && !c.is_control() && !"\"'<>`{}|^\\$;".contains(c))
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

/// ¿Hay un programa ejecutable con este nombre en una carpeta absoluta del `PATH`?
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

/// Abre una URL o un fichero con la app por defecto.
pub fn open(target: &str) {
    if let Some(cmd) = open_cmd(target, desktop()) {
        launch(cmd);
    }
}

/// Abre un fichero de texto en el editor de texto.
pub fn open_text(path: &Path) {
    if let Some(cmd) = open_text_cmd(path, desktop()) {
        launch(cmd);
    }
}

/// Enseña el fichero en el gestor de ficheros.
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

/// Un programa de Windows, por su nombre si no se encuentra (y fallará al lanzarlo).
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
            // Evitamos pasar URLs no confiables por el wrapper bash `wslview`: directo a explorer.exe
            // siempre que no contenga comas (que Explorer usa como separador de opciones).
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
        // El Bloc de notas está siempre y abre las rutas `\\wsl.localhost\…`; una extensión sin
        // app asociada (`.toml`) haría que Windows preguntara con qué abrirla.
        Desktop::Wsl { .. } => Some(command(windows("notepad.exe"), [wsl::windows_path(path)?])),
    }
}

fn reveal_cmd(path: &Path, d: Desktop) -> Option<Command> {
    if !path.is_absolute() || path.to_string_lossy().contains(char::is_control) {
        return None;
    }
    match d {
        // Sin una forma común de seleccionar el fichero: se abre su carpeta.
        Desktop::Linux => {
            let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
            Some(command("xdg-open", [dir]))
        },
        Desktop::Wsl { .. } => {
            let win = wsl::windows_path(path)?;
            // `explorer.exe` divide argumentos por `,`: si la ruta contiene coma o `\` dentro
            // de un componente Linux, abrimos su carpeta padre en vez de pasar `/select,`.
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
