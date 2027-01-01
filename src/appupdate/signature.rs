//! Comprueba el manifiesto con la clave pública incluida en Midterm.
//! Si el equipo no tiene gpgv, la interfaz ofrece la descarga manual.
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine;

#[cfg(target_os = "linux")]
pub(super) fn verifier() -> Option<PathBuf> {
    ["/usr/bin/gpgv", "/usr/bin/gpgv2", "/bin/gpgv"].into_iter().map(PathBuf::from).find(|p| p.is_file())
}

#[cfg(windows)]
pub(super) fn verifier() -> Option<PathBuf> {
    // Solo rutas de instalación, nunca el directorio de trabajo ni el PATH de un proyecto.
    ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .flat_map(|root| {
            [
                root.join("GnuPG/bin/gpgv.exe"),
                root.join("Git/usr/bin/gpgv.exe"),
                root.join("Programs/Git/usr/bin/gpgv.exe"),
            ]
        })
        .find(|p| p.is_file())
}

#[cfg(all(test, target_os = "macos"))]
pub(super) fn verifier() -> Option<PathBuf> {
    ["/opt/homebrew/bin/gpgv", "/usr/local/bin/gpgv"].into_iter().map(PathBuf::from).find(|p| p.is_file())
}

pub(super) fn verify(dir: &Path, manifest: &[u8], signature: &[u8]) -> io::Result<()> {
    let verifier = verifier().ok_or(io::ErrorKind::NotFound)?;
    let encoded = include_str!("../../assets/linux/midterm.asc")
        .lines()
        .skip_while(|line| !line.is_empty())
        .skip(1)
        .take_while(|line| !line.starts_with(['=', '-']))
        .collect::<String>();
    let key = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(io::Error::other)?;
    std::fs::write(dir.join("midterm.gpg"), key)?;
    std::fs::write(dir.join("sums"), manifest)?;
    std::fs::write(dir.join("sums.asc"), signature)?;
    // gpgv de Git para Windows usa rutas MSYS. Con el directorio de trabajo ya
    // aislado, el mismo nombre relativo funciona en MSYS, GnuPG nativo y Unix.
    let status = crate::os::command(verifier)
        .current_dir(dir)
        .env("GNUPGHOME", ".")
        .args(["--keyring", "./midterm.gpg", "sums.asc", "sums"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if cfg!(test) { Stdio::inherit() } else { Stdio::null() })
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_a_real_release_and_rejects_modified_manifests() {
        if verifier().is_none() {
            return;
        }
        let dir = tempfile::Builder::new().prefix("Midterm update ").tempdir().unwrap();
        let sums = include_bytes!("fixtures/SHA256SUMS-windows");
        let signature = include_bytes!("fixtures/SHA256SUMS-windows.asc");
        verify(dir.path(), sums, signature).unwrap();
        let mut modified = *sums;
        modified[0] ^= 1;
        assert!(verify(dir.path(), &modified, signature).is_err());
        assert!(verify(dir.path(), sums, b"").is_err());
    }
}
