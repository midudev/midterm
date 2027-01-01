//! Rutas de Windows. Nunca pasar enlaces ni nombres de fichero por cmd.exe.
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::launch;

fn folder(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn home_dir() -> PathBuf {
    folder("USERPROFILE").or_else(std::env::home_dir).unwrap_or_else(std::env::temp_dir)
}

pub fn data_dir() -> PathBuf {
    folder("LOCALAPPDATA").unwrap_or_else(|| home_dir().join("AppData/Local")).join("midterm")
}

pub fn cache_dir() -> PathBuf {
    data_dir().join("Cache")
}

pub fn config_dir() -> PathBuf {
    folder("APPDATA").unwrap_or_else(|| home_dir().join("AppData/Roaming")).join("midterm")
}

pub fn system32() -> PathBuf {
    folder("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32")
}

fn explorer() -> Command {
    Command::new(folder("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("explorer.exe"))
}

pub fn open(target: &str) {
    // El Explorador interpreta las opciones /select, /root… incluso dentro de comillas.
    // Los enlaces llegan de la lista de esquemas permitidos de la aplicación.
    if Path::new(target).is_absolute()
        || ["http://", "https://", "mailto:", "file://"].iter().any(|s| target.starts_with(s))
    {
        let mut cmd = explorer();
        cmd.arg(target);
        launch(cmd);
    }
}

pub fn open_text(path: &Path) {
    let mut cmd = Command::new(system32().join("notepad.exe"));
    cmd.arg(path);
    launch(cmd);
}

pub fn reveal(path: &Path) {
    let mut cmd = explorer();
    if path.is_file() {
        cmd.arg("/select,");
    }
    cmd.arg(path);
    launch(cmd);
}

/// En Windows, CreateProcess busca en el directorio de trabajo antes de PATH. Una terminal
/// puede arrancar en cualquier repositorio, así que resolvemos los programas explícitamente.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    let resolve = |p: PathBuf| {
        if p.extension().is_none() {
            let exe = p.with_extension("exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
        p.is_file().then_some(p)
    };
    if path.is_absolute() {
        return resolve(path.to_owned());
    }
    if path.components().count() != 1 {
        return None;
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| resolve(dir.join(path)))
}

pub fn git_bash() -> Option<PathBuf> {
    ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(folder)
        .flat_map(|dir| [dir.join("Git/bin/bash.exe"), dir.join("Programs/Git/bin/bash.exe")])
        .chain(which("git.exe").and_then(|git| Some(git.parent()?.parent()?.join("bin/bash.exe"))))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_executables() {
        assert!(which("cmd").is_some_and(|p| p.is_absolute()));
        assert!(which(r".\cmd.exe").is_none());
        assert!(config_dir().is_absolute());
    }
}
