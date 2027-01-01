//! WSL: Linux dentro de Windows. La ventana llega por WSLg, pero lo que se abre fuera (enlaces,
//! ficheros, el gestor de ficheros) va a Windows, con rutas de Windows.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// ¿Corre dentro de WSL? Lo dice la variable que pone WSL a lo que lanza o, si falta, el núcleo
/// (`…-microsoft-standard-WSL2`).
pub fn is_wsl() -> bool {
    static WSL: OnceLock<bool> = OnceLock::new();
    *WSL.get_or_init(|| {
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        detect(std::env::var_os("WSL_DISTRO_NAME").is_some(), &release)
    })
}

fn detect(distro_var: bool, kernel_release: &str) -> bool {
    distro_var || kernel_release.to_ascii_lowercase().contains("microsoft")
}

/// Un programa de Windows (`explorer.exe`, `notepad.exe`, `powershell.exe`): primero en su
/// carpeta estándar de `C:` y, si no existe ahí, en el `PATH`.
pub fn windows_exe(name: &str) -> Option<PathBuf> {
    if let Some(dir) = windows_dir(name) {
        let path = Path::new(dir).join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    super::in_path(name).then(|| PathBuf::from(name))
}

fn windows_dir(name: &str) -> Option<&'static str> {
    Some(match name {
        "explorer.exe" => "/mnt/c/Windows",
        "notepad.exe" => "/mnt/c/Windows/System32",
        "powershell.exe" => "/mnt/c/Windows/System32/WindowsPowerShell/v1.0",
        _ => return None,
    })
}

/// La ruta tal como la ve Windows: las unidades montadas (`/mnt/c/…`) como `C:\…` y lo demás
/// dentro de la distribución (`\\wsl.localhost\Ubuntu\home\…`). `None` si no es absoluta o no
/// se puede traducir (nunca se devuelve una ruta Linux `/…` a `explorer.exe`).
pub fn windows_path(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let text = path.to_string_lossy();
    if text.contains(char::is_control) {
        return None;
    }
    let distro = std::env::var("WSL_DISTRO_NAME").ok();
    convert(&text, distro.as_deref()).or_else(|| wslpath(path))
}

fn convert(path: &str, distro: Option<&str>) -> Option<String> {
    if !path.starts_with('/') || path.contains(char::is_control) {
        return None;
    }
    if let Some(rest) = path.strip_prefix("/mnt/") {
        let (drive, tail) = rest.split_once('/').unwrap_or((rest, ""));
        if drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(format!("{}:\\{}", drive.to_ascii_uppercase(), tail.replace('/', "\\")));
        }
    }
    let distro = distro.filter(|d| !d.is_empty() && !d.contains(['\\', '/', '\0']))?;
    Some(format!("\\\\wsl.localhost\\{distro}{}", path.replace('/', "\\")))
}

/// Sin el nombre de la distribución, se le pregunta a `wslpath` (devuelve `None` si falla).
fn wslpath(path: &Path) -> Option<String> {
    // La ruta ya es absoluta. Algunas versiones de wslpath interpretan "--" como ruta.
    let mut cmd = std::process::Command::new("wslpath");
    let out = crate::output_within(cmd.arg("-w").arg(path), std::time::Duration::from_secs(2))?;
    let s = String::from_utf8_lossy(&out).trim_end().to_string();
    (!s.is_empty() && !s.starts_with('/') && !s.contains(char::is_control)).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wsl() {
        assert!(detect(true, ""));
        assert!(detect(false, "5.15.167.4-microsoft-standard-WSL2\n"));
        assert!(detect(false, "4.4.0-19041-Microsoft\n"));
        assert!(!detect(false, "6.8.0-48-generic\n"));
    }

    #[test]
    fn finds_windows_programs_off_the_path() {
        assert_eq!(windows_dir("powershell.exe"), Some("/mnt/c/Windows/System32/WindowsPowerShell/v1.0"));
        assert_eq!(windows_dir("cmd.exe"), None);
        // Fuera de WSL no hay ni en el `PATH` ni en `C:`.
        if !Path::new("/mnt/c/Windows").exists() {
            assert_eq!(windows_exe("explorer.exe"), None);
        }
    }

    #[test]
    fn converts_paths_for_windows() {
        assert_eq!(convert("/mnt/c/Users/a/x.pdf", None).as_deref(), Some("C:\\Users\\a\\x.pdf"));
        assert_eq!(convert("/mnt/d", None).as_deref(), Some("D:\\"));
        assert_eq!(
            convert("/home/a/x.txt", Some("Ubuntu")).as_deref(),
            Some("\\\\wsl.localhost\\Ubuntu\\home\\a\\x.txt")
        );
        assert_eq!(convert("/mnt/wsl/x", Some("Ubuntu")).as_deref(), Some("\\\\wsl.localhost\\Ubuntu\\mnt\\wsl\\x"));
        assert_eq!(convert("/home/a", None), None);
    }
}
