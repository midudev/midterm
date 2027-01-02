//! WSL: Linux inside Windows. The window renders via WSLg, but anything opened externally
//! (links, files, file manager) goes to Windows using Windows paths.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Whether we are running inside WSL. Detected via the env var set by WSL or, if absent, the
/// kernel release string (`…-microsoft-standard-WSL2`).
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

/// Finds a Windows executable (`explorer.exe`, `notepad.exe`, `powershell.exe`): checks its
/// standard location on `C:` first, then falls back to `PATH`.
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

/// Translates a Linux path as seen by Windows: mounted drives (`/mnt/c/…`) become `C:\…` and
/// everything else inside the distro becomes `\\wsl.localhost\Ubuntu\home\…`. Returns `None` if
/// not absolute or untranslatable (never passes a Linux `/…` path to `explorer.exe`).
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

/// Without the distro name, ask `wslpath` (returns `None` on failure).
fn wslpath(path: &Path) -> Option<String> {
    // The path is already absolute. Some versions of wslpath interpret "--" as a path.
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
        // Outside WSL it is neither in `PATH` nor on `C:`.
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
