//! Actualizaciones de Midterm para macOS, Linux y Windows: busca la última versión publicada en
//! GitHub (`midudev/midterm`), la descarga con progreso, verifica su integridad y la firma
//! (Developer ID y notarización en macOS, OpenPGP en Linux y Windows) y la instala al cerrar para
//! abrirla ya actualizada.
//!
//! Cuando la app no puede reemplazarse a sí misma (paquete del sistema en Linux, AppTranslocation
//! en macOS, carpeta sin permisos o compilación de desarrollo), el botón de la barra sigue
//! apareciendo y abre directamente la descarga en el navegador.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::i18n::{t, tf, S};

#[cfg(any(test, windows, target_os = "linux"))]
mod signature;

/// Repositorio de GitHub del que salen las versiones.
pub const REPO: &str = "midudev/midterm";
/// Identificador del bundle en macOS (`Info.plist`).
#[cfg(target_os = "macos")]
const BUNDLE_ID: &str = "dev.midu.midterm";
/// Equipo del certificado «Developer ID Application» que firma las versiones de macOS.
#[cfg(target_os = "macos")]
const TEAM_ID: &str = "P4DNBM9D8V";
#[cfg(target_os = "macos")]
const APP_NAME: &str = "Midterm.app";

/// Argumento con el que la app se lanza a sí misma para terminar de instalar tras cerrarse.
pub const FINISH_FLAG: &str = "--finish-update";

/// Límite de tamaño de las respuestas JSON de GitHub (4 MB).
const MAX_JSON: usize = 4 * 1024 * 1024;
/// Límite de tamaño del paquete descargado (256 MB).
const MAX_DOWNLOAD: usize = 256 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// Tiempo máximo que el ayudante espera a que se cierre la app antes de abortar.
const WAIT_FOR_EXIT: Duration = Duration::from_secs(120);

// ───────────────────────── Versiones ─────────────────────────

/// Versión `X.Y.Z`, con sufijo opcional (`-beta.1`) que va antes de la final.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    pre: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => {
                if pre.split('.').any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                    return None;
                }
                (core, Some(pre.to_string()))
            },
            None => (text, None),
        };
        let mut parts = core.split('.').map(|n| {
            if n.len() > 1 && n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            n.parse::<u64>().ok()
        });
        let numbers = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self { numbers, pre })
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("versión de Cargo.toml")
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Con los mismos números, la versión final va después de sus betas.
        self.numbers.cmp(&other.numbers).then_with(|| match (&self.pre, &other.pre) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(a), Some(b)) => a.cmp(b),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(f, "{major}.{minor}.{patch}")?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

// ───────────────────────── Plataforma e instalación ─────────────────────────

/// Cómo está instalado Midterm en esta máquina.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    /// macOS: bundle `Midterm.app`.
    MacApp,
    /// Windows: instalador MSI por usuario (`%LOCALAPPDATA%\Programs\Midterm\midterm.exe`).
    WindowsMsi,
    /// Windows: ejecutable portátil `midterm.exe`.
    WindowsPortable,
    /// Linux: `Midterm-*.AppImage` (detectado por `APPIMAGE`).
    LinuxAppImage,
    /// Linux: binario independiente / `.tar.gz` en una carpeta con permiso de escritura.
    LinuxTarball,
    /// Linux: gestionado por el gestor de paquetes del sistema (`apt`, `dnf`, `pacman`…).
    LinuxPackage,
}

impl InstallKind {
    fn tag(self) -> &'static str {
        match self {
            Self::MacApp => "mac-app",
            Self::WindowsMsi => "win-msi",
            Self::WindowsPortable => "win-portable",
            Self::LinuxAppImage => "linux-appimage",
            Self::LinuxTarball => "linux-tarball",
            Self::LinuxPackage => "linux-package",
        }
    }

    fn from_tag(s: &str) -> Option<Self> {
        match s {
            "mac-app" => Some(Self::MacApp),
            "win-msi" => Some(Self::WindowsMsi),
            "win-portable" => Some(Self::WindowsPortable),
            "linux-appimage" => Some(Self::LinuxAppImage),
            "linux-tarball" => Some(Self::LinuxTarball),
            "linux-package" => Some(Self::LinuxPackage),
            _ => None,
        }
    }
}

/// Dónde vive la instalación actual que se puede reemplazar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: InstallKind,
    pub path: PathBuf,
}

/// Paquete descargable de la release que corresponde a este sistema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub filename: String,
    pub url: String,
    pub checksum_url: String,
    /// `true` si el fichero de suma trae solo el hash de este archivo (`.zip.sha256` en macOS);
    /// `false` si es una lista `SHA256SUMS` con varios archivos (Linux y Windows).
    pub single_checksum: bool,
}

/// Una versión publicada en GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Notas de la release en Markdown.
    pub notes: String,
    /// Página de la release en GitHub.
    pub page: String,
    /// Enlace directo al paquete más adecuado para este sistema (si existe).
    pub download_url: Option<String>,
    /// Paquete verificable con SHA-256 para instalar desde la app (si existe).
    pub package: Option<Package>,
}

/// Versión preparada en disco y verificada, lista para sustituir a la actual al cerrar.
#[derive(Debug)]
pub struct Staged {
    kind: InstallKind,
    path: PathBuf,
    dir: tempfile::TempDir,
}

/// Mensajes del hilo de actualizaciones hacia el hilo principal.
#[derive(Debug)]
pub enum Event {
    /// Resultado de buscar una versión nueva (automática o manual).
    Checked { manual: bool, result: Result<Option<Release>, String> },
    /// Progreso de la descarga (0.0 a 1.0).
    Progress(f32),
    /// Descarga y verificación completadas.
    Prepared(Result<Staged, String>),
    /// Novedades desde `from` hasta la versión actual.
    WhatsNew { from: Version, changes: Vec<Changes> },
}

/// Novedades de una versión publicada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    pub version: Version,
    pub page: String,
    /// Día de publicación (`AAAA-MM-DD`).
    pub date: Option<String>,
    /// Apartados (`New`, `Fixes`, `Performance`) con sus puntos.
    pub sections: Vec<(String, Vec<String>)>,
}

/// Sistema y arquitectura para seleccionar los artefactos de la release (permite probar todos
/// los sistemas desde cualquier máquina).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum Platform {
    MacArm64,
    WindowsX64,
    WindowsArm64,
    LinuxX86_64,
    LinuxAarch64,
}

impl Platform {
    fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacArm64
        }
        #[cfg(all(windows, target_arch = "aarch64"))]
        {
            Self::WindowsArm64
        }
        #[cfg(all(windows, not(target_arch = "aarch64")))]
        {
            Self::WindowsX64
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            Self::LinuxAarch64
        }
        #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
        {
            Self::LinuxX86_64
        }
    }
}

/// Detecta la instalación actual de Midterm, o `None` si se ejecuta desde `target/` (`cargo run`).
pub fn running_target() -> Option<Target> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok()?;
        let app = exe.parent()?.parent()?.parent()?;
        (app.extension()? == "app").then(|| Target { kind: InstallKind::MacApp, path: app.to_path_buf() })
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok()?;
        if exe.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target")) {
            return None;
        }
        let msi_dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|d| d.join("Programs").join("Midterm"));
        let is_msi = msi_dir.is_some_and(|dir| {
            exe.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
                && dir.join("LICENSE.txt").is_file()
        });
        let kind = if is_msi { InstallKind::WindowsMsi } else { InstallKind::WindowsPortable };
        Some(Target { kind, path: exe })
    }
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        if let Some(appimage) = crate::os::appimage_for(&exe) {
            return Some(Target { kind: InstallKind::LinuxAppImage, path: appimage });
        }
        if exe.components().any(|c| c.as_os_str() == "target") {
            return None;
        }
        let parent = exe.parent().unwrap_or(Path::new("/"));
        let kind = if !exe.starts_with("/usr/bin") && ffi::proc::is_writable(parent) && ffi::proc::is_writable(&exe) {
            InstallKind::LinuxTarball
        } else {
            InstallKind::LinuxPackage
        };
        Some(Target { kind, path: exe })
    }
}

/// Por qué no se puede instalar automáticamente encima de `target`; `None` si sí se puede.
/// Si devuelve `Some`, el botón sigue saliendo y abre directamente la descarga en el navegador.
pub fn install_blocker(target: Option<&Target>) -> Option<S> {
    let Some(target) = target else {
        return Some(S::UpdateBlockerDev);
    };
    if matches!(
        target.kind,
        InstallKind::LinuxAppImage | InstallKind::LinuxTarball | InstallKind::WindowsPortable | InstallKind::WindowsMsi
    ) && !has_verifier()
    {
        return Some(S::UpdateBlockerVerifier);
    }
    match target.kind {
        InstallKind::MacApp => {
            if target.path.components().any(|c| c.as_os_str() == "AppTranslocation") {
                return Some(S::UpdateBlockerTranslocation);
            }
            if !path_writable(&target.path) {
                return Some(S::UpdateBlockerPermission);
            }
            None
        },
        InstallKind::LinuxPackage => Some(S::UpdateBlockerSystemPkg),
        InstallKind::LinuxAppImage
        | InstallKind::LinuxTarball
        | InstallKind::WindowsMsi
        | InstallKind::WindowsPortable => {
            if !path_writable(&target.path) {
                return Some(S::UpdateBlockerPermission);
            }
            None
        },
    }
}

fn has_verifier() -> bool {
    #[cfg(target_os = "macos")]
    return true;
    #[cfg(any(windows, target_os = "linux"))]
    signature::verifier().is_some()
}

fn path_writable(path: &Path) -> bool {
    let parent = path.parent().unwrap_or(Path::new("/"));
    #[cfg(unix)]
    {
        ffi::proc::is_writable(parent) && ffi::proc::is_writable(path)
    }
    #[cfg(windows)]
    {
        // En Windows comprobamos si podemos crear un fichero temporal en la carpeta de la app.
        let probe = parent.join(format!(".midterm-write-test-{}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            },
            Err(_) => false,
        }
    }
}

// ───────────────────────── Consulta a GitHub ─────────────────────────

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// Consulta la última versión publicada en GitHub; devuelve `Some` si es posterior a `current`.
pub fn check(current: &Version, kind: Option<InstallKind>) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = http_get(
        &url,
        &[("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")],
        MAX_JSON,
        &mut |_, _| {},
    )?;
    let release: GitHubRelease = serde_json::from_slice(&resp).map_err(|_| t(S::UpdateBadResponse).to_string())?;
    Ok(newer_release(release, current, Platform::current(), kind))
}

fn newer_release(
    release: GitHubRelease,
    current: &Version,
    plat: Platform,
    kind: Option<InstallKind>,
) -> Option<Release> {
    let version = Version::parse(&release.tag_name)?;
    if release.draft || release.prerelease || version.pre.is_some() || version <= *current {
        return None;
    }
    let (package, download_url) = select_assets(&release.assets, &version, plat, kind);
    Some(Release {
        version,
        notes: release.body.unwrap_or_default().trim().to_string(),
        page: release.html_url,
        download_url,
        package,
    })
}

fn find_asset(assets: &[GitHubAsset], name: &str) -> Option<String> {
    assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.clone())
}

/// Elige el paquete verificable y el enlace directo de descarga para `plat` y `kind`.
fn select_assets(
    assets: &[GitHubAsset],
    version: &Version,
    plat: Platform,
    kind: Option<InstallKind>,
) -> (Option<Package>, Option<String>) {
    let (asset_name, checksum_name, single_checksum): (String, String, bool) = match plat {
        Platform::MacArm64 => {
            let zip = format!("Midterm-{version}-macos-arm64.zip");
            let sha = format!("{zip}.sha256");
            (zip, sha, true)
        },
        Platform::WindowsX64 | Platform::WindowsArm64 => {
            let arch = if plat == Platform::WindowsArm64 { "arm64" } else { "x64" };
            let ext = if kind == Some(InstallKind::WindowsPortable) { "exe" } else { "msi" };
            (format!("Midterm-{version}-windows-{arch}.{ext}"), "SHA256SUMS-windows".into(), false)
        },
        Platform::LinuxX86_64 | Platform::LinuxAarch64 => {
            let arch = if plat == Platform::LinuxAarch64 { "aarch64" } else { "x86_64" };
            let name = match kind {
                Some(InstallKind::LinuxTarball) => format!("midterm-{version}-linux-{arch}.tar.gz"),
                _ => format!("Midterm-{version}-{arch}.AppImage"),
            };
            (name, "SHA256SUMS".into(), false)
        },
    };
    let download_url = find_asset(assets, &asset_name);
    let package = download_url.as_ref().and_then(|url| {
        let checksum_url = find_asset(assets, &checksum_name)?;
        if !single_checksum {
            find_asset(assets, &format!("{checksum_name}.asc"))?;
        }
        Some(Package { filename: asset_name, url: url.clone(), checksum_url, single_checksum })
    });
    (package, download_url)
}

/// Las versiones publicadas después de `from` y hasta `to` (incluida), de la más nueva a la más antigua.
pub fn changes_between(from: &Version, to: &Version) -> Result<Vec<Changes>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=30");
    let resp = http_get(
        &url,
        &[("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")],
        MAX_JSON,
        &mut |_, _| {},
    )?;
    let releases: Vec<GitHubRelease> =
        serde_json::from_slice(&resp).map_err(|_| t(S::UpdateBadResponse).to_string())?;
    Ok(select_changes(releases, from, to))
}

fn select_changes(releases: Vec<GitHubRelease>, from: &Version, to: &Version) -> Vec<Changes> {
    let mut changes: Vec<Changes> = releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| {
            let version = Version::parse(&r.tag_name)?;
            (version.pre.is_none() && version > *from && version <= *to).then(|| Changes {
                sections: note_sections(r.body.as_deref().unwrap_or_default()),
                date: r.published_at.and_then(|d| d.get(..10).map(str::to_string)),
                page: r.html_url,
                version,
            })
        })
        .collect();
    crate::sort::by(&mut changes, |a, b| b.version.cmp(&a.version));
    changes
}

/// Los puntos de las notas de una release, agrupados por apartado (`## New`, `## Fixes`…).
/// El apartado `Install` se omite: no es una novedad.
pub fn note_sections(notes: &str) -> Vec<(String, Vec<String>)> {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut title = String::new();
    for line in notes.lines().map(str::trim) {
        if let Some(heading) = line.strip_prefix("## ") {
            title = heading.trim().to_string();
            continue;
        }
        let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) else { continue };
        if title.eq_ignore_ascii_case("install") || item.trim().is_empty() {
            continue;
        }
        match sections.last_mut() {
            Some((last, items)) if *last == title => items.push(item.trim().to_string()),
            _ => sections.push((title.clone(), vec![item.trim().to_string()])),
        }
    }
    sections
}

/// Resumen de novedades (hasta 6 líneas con viñeta) para el tooltip del botón.
pub fn highlights(notes: &str) -> Vec<String> {
    const MAX: usize = 6;
    let items: Vec<String> = note_sections(notes)
        .into_iter()
        .flat_map(|(_, items)| items)
        .map(|item| format!("• {}", capitalize(&item)))
        .collect();
    if items.len() <= MAX {
        return items;
    }
    let more = items.len() - (MAX - 1);
    let mut shown = items[..MAX - 1].to_vec();
    shown.push(tf(S::UpdateMoreChanges, &[&more]));
    shown
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

// ───────────────────────── Descarga y verificación ─────────────────────────

/// Carpeta donde se prepara la actualización: en Unix tiene que estar en el mismo volumen que
/// `target` para que el intercambio sea atómico.
fn staging_dir(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or(Path::new("/"));
    let cache = platform::cache_dir().join("Update");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let device = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
        let _ = crate::os::private_dir().create(&cache);
        if device(&cache).is_some() && device(&cache) == device(parent) {
            return cache;
        }
        parent.join(".Midterm-update")
    }
    #[cfg(windows)]
    {
        // En Windows, si está en la misma letra de unidad (C:\), usamos caché; si no, al lado.
        let root = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
        if root(&cache) == root(parent) {
            let _ = crate::os::private_dir().create(&cache);
            return cache;
        }
        parent.join(".Midterm-update")
    }
}

fn new_stage(root: &Path) -> io::Result<tempfile::TempDir> {
    crate::os::private_dir().create(root)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.prefix("midterm-").tempdir_in(root)?;
    std::fs::write(dir.path().join(".midterm-stage"), std::process::id().to_string())?;
    Ok(dir)
}

/// Descarga el paquete de `release`, comprueba su SHA-256 y la firma/formato del sistema, y lo
/// deja listo para [`install_when_closed`].
pub fn prepare(
    release: &Release,
    target: &Target,
    progress: &mut dyn FnMut(usize, Option<usize>),
) -> Result<Staged, String> {
    let pkg = release.package.as_ref().ok_or_else(|| t(S::UpdateNoAsset).to_string())?;
    let root = staging_dir(&target.path);
    let dir = new_stage(&root).map_err(|e| e.to_string())?;
    let stage = dir.path();
    let sum_bytes = http_get(&pkg.checksum_url, &[], MAX_JSON, &mut |_, _| {})?;
    #[cfg(any(windows, target_os = "linux"))]
    {
        let sig = http_get(&format!("{}.asc", pkg.checksum_url), &[], 64 * 1024, &mut |_, _| {})?;
        signature::verify(stage, &sum_bytes, &sig).map_err(|_| t(S::UpdateInvalidSignature).to_string())?;
    }
    let sum_text = String::from_utf8_lossy(&sum_bytes);
    let expected = expected_sha256(&sum_text, &pkg.filename, pkg.single_checksum)
        .ok_or_else(|| t(S::UpdateChecksumMismatch).to_string())?;
    let bytes = http_get(&pkg.url, &[], MAX_DOWNLOAD, progress)?;
    progress(bytes.len(), Some(bytes.len()));
    if !expected.eq_ignore_ascii_case(&sha256_hex(&bytes)) {
        return Err(t(S::UpdateChecksumMismatch).to_string());
    }

    let path = match target.kind {
        InstallKind::MacApp => prepare_macos(&bytes, &release.version, stage),
        InstallKind::WindowsPortable => prepare_windows_portable(&bytes, stage),
        InstallKind::WindowsMsi => prepare_windows_msi(&bytes, &pkg.filename, stage),
        InstallKind::LinuxAppImage => prepare_linux_appimage(&bytes, stage),
        InstallKind::LinuxTarball => prepare_linux_tarball(&bytes, &release.version, stage),
        InstallKind::LinuxPackage => Err(t(S::UpdateBlockerSystemPkg).to_string()),
    }?;
    Ok(Staged { kind: target.kind, path, dir })
}

/// Extrae el hash SHA-256 esperado para `filename` desde un fichero `.sha256` o `SHA256SUMS`.
fn expected_sha256(text: &str, filename: &str, single: bool) -> Option<String> {
    let mut found = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (hash, file) = match line.split_once(char::is_whitespace) {
            Some((hash, file)) => (hash, file.trim_start()),
            None if single => (line, filename),
            None => return None,
        };
        let file = file.strip_prefix('*').unwrap_or(file);
        if !is_sha256(hash) || single && file != filename {
            return None;
        }
        if file == filename && found.replace(hash).is_some() {
            return None;
        }
    }
    found.map(str::to_string)
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(target_os = "macos")]
fn prepare_macos(zip: &[u8], version: &Version, stage: &Path) -> Result<PathBuf, String> {
    let zip_path = stage.join("Midterm.zip");
    std::fs::write(&zip_path, zip).map_err(|e| e.to_string())?;
    let unzipped = stage.join("app");
    run_cmd(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip_path).arg(&unzipped))
        .map_err(|_| t(S::UpdateExtractFailed).to_string())?;
    let _ = std::fs::remove_file(&zip_path);
    let entries: Vec<_> = std::fs::read_dir(&unzipped)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .collect();
    if entries != [APP_NAME] {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    let new_app = unzipped.join(APP_NAME);
    verify_macos(&new_app, version)?;
    Ok(new_app)
}

#[cfg(not(target_os = "macos"))]
fn prepare_macos(_zip: &[u8], _version: &Version, _stage: &Path) -> Result<PathBuf, String> {
    Err("macOS only".into())
}

/// Comprueba versión, versión mínima de macOS, firma Developer ID y notarización de Apple.
#[cfg(target_os = "macos")]
fn verify_macos(app: &Path, version: &Version) -> Result<(), String> {
    let plist = app.join("Contents/Info.plist");
    let found = cmd_output(
        Command::new("/usr/bin/plutil").args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"]).arg(&plist),
    )?;
    if Version::parse(&found).as_ref() != Some(version) {
        return Err(tf(S::UpdateWrongVersion, &[&found.trim(), version]));
    }
    if let Ok(minimum) = cmd_output(
        Command::new("/usr/bin/plutil").args(["-extract", "LSMinimumSystemVersion", "raw", "-o", "-"]).arg(&plist),
    ) {
        let system = ffi::proc::sysctl_string("kern.osproductversion").unwrap_or_default();
        if !macos_at_least(&system, &minimum) {
            return Err(tf(S::UpdateRequiresMacOs, &[version, &minimum.trim()]));
        }
    }
    let requirement = format!(
        "=anchor apple generic and identifier \"{BUNDLE_ID}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{TEAM_ID}\""
    );
    run_cmd(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict", "-R", &requirement]).arg(app))
        .map_err(|_| t(S::UpdateInvalidSignature).to_string())?;
    run_cmd(Command::new("/usr/sbin/spctl").args(["--assess", "--type", "execute"]).arg(app))
        .map_err(|_| t(S::UpdateNotNotarized).to_string())?;
    Ok(())
}

/// Comprueba que `system` (p. ej. `27.1`) es al menos `minimum` (p. ej. `27.0`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_at_least(system: &str, minimum: &str) -> bool {
    let parse = |s: &str| -> Option<(u32, u32)> {
        let mut p = s.trim().split('.').map(|n| n.parse::<u32>().ok());
        Some((p.next()??, p.next().unwrap_or(Some(0))?))
    };
    parse(system).zip(parse(minimum)).is_none_or(|(sys, min)| sys >= min)
}

/// Comprueba la cabecera PE de un ejecutable de Windows: firma `PE`, arquitectura y subsistema GUI.
fn verify_windows_pe(bytes: &[u8], arm64: bool) -> bool {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return false;
    }
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    let Some(header) = bytes.get(pe..pe + 24 + 70) else { return false };
    if &header[0..4] != b"PE\0\0" {
        return false;
    }
    let machine = u16::from_le_bytes([header[4], header[5]]);
    let expected = if arm64 { 0xaa64 } else { 0x8664 };
    if machine != expected {
        return false;
    }
    // Optional header empieza en pe + 24; Subsystem está en +68.
    let subsystem = u16::from_le_bytes([header[24 + 68], header[24 + 69]]);
    subsystem == 2
}

fn prepare_windows_portable(bytes: &[u8], stage: &Path) -> Result<PathBuf, String> {
    if !verify_windows_pe(bytes, cfg!(target_arch = "aarch64")) {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    let staged = stage.join("midterm-new.exe");
    std::fs::write(&staged, bytes).map_err(|e| e.to_string())?;
    Ok(staged)
}

fn prepare_windows_msi(bytes: &[u8], filename: &str, stage: &Path) -> Result<PathBuf, String> {
    // Cabecera de fichero compuesto OLE (MSI).
    const OLE_MAGIC: &[u8; 8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";
    if !bytes.starts_with(OLE_MAGIC) {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    if Path::new(filename).file_name() != Some(filename.as_ref()) {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    let staged = stage.join(filename);
    std::fs::write(&staged, bytes).map_err(|e| e.to_string())?;
    Ok(staged)
}

#[cfg(target_os = "linux")]
fn prepare_linux_appimage(bytes: &[u8], stage: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    if !bytes.starts_with(b"\x7fELF") {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    let staged = stage.join("Midterm.AppImage");
    std::fs::write(&staged, bytes).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    Ok(staged)
}

#[cfg(not(target_os = "linux"))]
fn prepare_linux_appimage(_bytes: &[u8], _stage: &Path) -> Result<PathBuf, String> {
    Err("Linux only".into())
}

#[cfg(target_os = "linux")]
fn prepare_linux_tarball(bytes: &[u8], version: &Version, stage: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let tar_path = stage.join("midterm.tar.gz");
    std::fs::write(&tar_path, bytes).map_err(|e| e.to_string())?;
    let unpacked = stage.join("unpacked");
    std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    run_cmd(
        Command::new("/usr/bin/tar").env_remove("TAR_OPTIONS").args(["-xzf"]).arg(&tar_path).arg("-C").arg(&unpacked),
    )
    .map_err(|_| t(S::UpdateExtractFailed).to_string())?;
    let _ = std::fs::remove_file(&tar_path);
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" };
    let bin = unpacked.join(format!("midterm-{version}-linux-{arch}/bin/midterm"));
    if !bin.is_file() {
        return Err(t(S::UpdateExtractFailed).to_string());
    }
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    let out = cmd_output(Command::new(&bin).arg("--version")).map_err(|_| t(S::UpdateExtractFailed).to_string())?;
    let expected = format!("midterm {version}");
    if out.trim() != expected {
        return Err(tf(S::UpdateWrongVersion, &[&out.trim(), version]));
    }
    Ok(bin)
}

#[cfg(not(target_os = "linux"))]
fn prepare_linux_tarball(_bytes: &[u8], _version: &Version, _stage: &Path) -> Result<PathBuf, String> {
    Err("Linux only".into())
}

// ───────────────────────── Instalación al cerrar ─────────────────────────

/// Programa la instalación de `staged`: en cuanto se cierre este proceso, el ayudante
/// ([`finish`]) sustituye la versión instalada y vuelve a abrir Midterm. Devuelve su pid: lo que
/// se cierra al salir no puede llevárselo por delante (`os::close_leftovers`).
pub fn install_when_closed(staged: Staged, target: &Target) -> Result<u32, String> {
    if staged.kind != target.kind {
        return Err(t(S::UpdateScheduleFailed).into());
    }
    let helper = helper_exe(&staged)?;
    let mut cmd = Command::new(&helper);
    cmd.arg(FINISH_FLAG)
        .arg(std::process::id().to_string())
        .arg(staged.kind.tag())
        .arg(&staged.path)
        .arg(&target.path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x0000_0008 | 0x0800_0000 | 0x0000_0200);
    }
    let child = cmd.spawn().map_err(|e| format!("{}: {e}", t(S::UpdateScheduleFailed)))?;
    // Desde ahora limpia el ayudante, incluso si hay dos instancias de Midterm.
    let _ = staged.dir.keep();
    Ok(child.id())
}

/// Qué ejecutable corre `--finish-update` para que nunca mantenga bloqueada la instalación vieja.
fn helper_exe(_staged: &Staged) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Conservar el protocolo de la versión que programa la actualización. En
    // Windows ejecutar una copia para poder renombrar ambos EXE.
    #[cfg(windows)]
    {
        let copy = _staged.dir.path().join("midterm-updater.exe");
        std::fs::copy(&exe, &copy).map_err(|e| e.to_string())?;
        Ok(copy)
    }
    #[cfg(unix)]
    Ok(exe)
}

fn stage_for(root: &Path, staged: &Path) -> Option<PathBuf> {
    let relative = staged.strip_prefix(root).ok()?;
    if relative.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return None;
    }
    let name = relative.iter().next()?.to_str()?;
    let suffix = name.strip_prefix("midterm-")?;
    if suffix.len() < 6 || !suffix.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let dir = root.join(name);
    if !dir.join(".midterm-stage").symlink_metadata().ok()?.is_file()
        || !dir.symlink_metadata().ok()?.is_dir()
        || staged.symlink_metadata().ok()?.is_symlink()
    {
        return None;
    }
    let resolved = staged.canonicalize().ok()?;
    let canonical_dir = dir.canonicalize().ok()?;
    (resolved != canonical_dir && resolved.starts_with(canonical_dir)).then_some(dir)
}

/// `midterm --finish-update <pid> <kind> <staged> <target>`: espera a que termine `pid`, aplica
/// la actualización y relanza Midterm.
pub fn finish(args: &[std::ffi::OsString]) -> i32 {
    let [_, flag, pid, kind, staged, target] = args else { return 2 };
    let Some(pid) = pid.to_str().and_then(|p| p.parse::<u32>().ok()).filter(|p| *p > 0) else { return 2 };
    let Some(kind) = kind.to_str().and_then(InstallKind::from_tag) else { return 2 };
    let (staged, target) = (Path::new(staged), Path::new(target));
    if flag != FINISH_FLAG || !target.is_absolute() || !staged.is_absolute() || !target.exists() {
        return 2;
    }
    #[cfg(unix)]
    if running_target().is_none_or(|t| t.kind != kind || t.path != target) || kind == InstallKind::LinuxPackage {
        return 2;
    }
    let Some(stage) = stage_for(&staging_dir(target), staged) else { return 2 };
    if std::fs::read_to_string(stage.join(".midterm-stage")).ok() != Some(pid.to_string()) {
        return 2;
    }
    #[cfg(windows)]
    if !matches!(kind, InstallKind::WindowsPortable | InstallKind::WindowsMsi)
        || target.extension().is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
        || std::env::current_exe().ok() != Some(stage.join("midterm-updater.exe"))
    {
        return 2;
    }
    let deadline = Instant::now() + WAIT_FOR_EXIT;
    while ffi::proc::is_alive(pid) {
        if Instant::now() > deadline {
            clean(&stage);
            return 1;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    let result = apply_update(kind, staged, target);
    if let Err(err) = &result {
        let _ = write_failure(err);
    }
    // En macOS y Linux podemos limpiar el staging ya; en Windows el propio ayudante corre desde
    // staging y se limpia en un arranque posterior (`clean_leftovers`).
    #[cfg(unix)]
    clean(&stage);

    relaunch(kind, target)
}

fn apply_update(kind: InstallKind, staged: &Path, target: &Path) -> Result<(), String> {
    match kind {
        #[cfg(target_os = "macos")]
        InstallKind::MacApp => {
            if staged.file_name() != Some(APP_NAME.as_ref()) {
                return Err("invalid staged app".into());
            }
            ffi::proc::swap_paths(staged, target).map_err(|e| e.to_string())?;
            let _ = Command::new("/usr/bin/touch").arg(target).status();
            Ok(())
        },
        #[cfg(target_os = "linux")]
        InstallKind::LinuxAppImage => {
            std::fs::rename(staged, target).map_err(|e| e.to_string())?;
            Ok(())
        },
        #[cfg(target_os = "linux")]
        InstallKind::LinuxTarball => {
            // Reemplazo atómico del binario; si vienen fuentes junto a `bin/`, las actualizamos.
            std::fs::rename(staged, target).map_err(|e| e.to_string())?;
            if let (Some(new_root), Some(old_root)) =
                (staged.parent().and_then(Path::parent), target.parent().and_then(Path::parent))
            {
                let new_fonts = new_root.join("share/midterm/fonts");
                let old_fonts = old_root.join("share/midterm/fonts");
                if new_fonts.is_dir() && old_fonts.is_dir() {
                    if let Ok(entries) = std::fs::read_dir(&new_fonts) {
                        for entry in entries.flatten() {
                            let dest = old_fonts.join(entry.file_name());
                            let _ = std::fs::copy(entry.path(), dest);
                        }
                    }
                }
            }
            Ok(())
        },
        #[cfg(windows)]
        InstallKind::WindowsPortable => {
            // Mismo volumen. Si el antivirus retiene el destino, la instalación
            // anterior permanece intacta hasta que el reemplazo atómico funcione.
            for _ in 0..20 {
                if std::fs::rename(staged, target).is_ok() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            std::fs::rename(staged, target).map_err(|e| e.to_string())
        },
        #[cfg(windows)]
        InstallKind::WindowsMsi => {
            let msiexec = platform::system32().join("msiexec.exe");
            let status = Command::new(msiexec)
                .args(["/i"])
                .arg(staged)
                .args(["/qb", "/norestart"])
                .status()
                .map_err(|e| e.to_string())?;
            if !matches!(status.code(), Some(0 | 3010)) {
                return Err(format!("msiexec: {status}"));
            }
            Ok(())
        },
        _ => Err("unsupported platform".into()),
    }
}

fn relaunch(kind: InstallKind, target: &Path) -> i32 {
    #[cfg(target_os = "macos")]
    {
        let _ = kind;
        match Command::new("/usr/bin/open").arg(target).status() {
            Ok(s) if s.success() => 0,
            _ => 1,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new(target);
        if kind == InstallKind::LinuxAppImage {
            command.env_remove("APPIMAGE").env_remove("APPDIR");
        }
        match command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(_) => 0,
            Err(_) => 1,
        }
    }
    #[cfg(windows)]
    {
        let _ = kind;
        match Command::new(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(_) => 0,
            Err(_) => 1,
        }
    }
}

// ───────────────────────── Estado persistente y limpieza ─────────────────────────

fn failure_marker() -> PathBuf {
    platform::cache_dir().join("update-failed.txt")
}

fn write_failure(err: &str) -> io::Result<()> {
    let marker = failure_marker();
    if let Some(dir) = marker.parent() {
        let _ = crate::os::private_dir().create(dir);
    }
    std::fs::write(marker, err)
}

/// Si falló la última instalación al cerrar, devuelve el motivo (una sola vez).
pub fn take_failure() -> Option<String> {
    let marker = failure_marker();
    let text = std::fs::read_to_string(&marker).ok()?;
    let _ = std::fs::remove_file(&marker);
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Borra restos de una actualización anterior.
pub fn clean_leftovers(target: &Target) {
    let root = staging_dir(&target.path);
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|f| f.is_dir()) || !entry.file_name().to_string_lossy().starts_with("midterm-")
        {
            continue;
        }
        // Un segundo arranque no debe borrar una descarga en curso.
        if path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 86400)
            && path.join(".midterm-stage").is_file()
        {
            clean(&path);
        }
    }
}

fn clean(stage: &Path) {
    if stage.exists() {
        let _ = std::fs::remove_dir_all(stage);
    }
}

fn last_version_path() -> PathBuf {
    crate::config::data_dir().join("last-version")
}

/// Lee la última versión con la que se abrió Midterm y guarda la actual.
/// Devuelve `Some(anterior)` solo si el perfil ya existía con una versión más antigua.
pub fn check_upgraded_from() -> Option<Version> {
    check_upgraded_from_in(&last_version_path(), &Version::current())
}

fn check_upgraded_from_in(path: &Path, current: &Version) -> Option<Version> {
    let prev = std::fs::read_to_string(path).ok().and_then(|s| Version::parse(&s));
    if let Some(dir) = path.parent() {
        let _ = crate::os::private_dir().create(dir);
    }
    let _ = std::fs::write(path, current.to_string());
    prev.filter(|p| p < current)
}

/// Guarda `version` como última vista (usado si la lectura de novedades falló y se reintenta luego).
pub fn restore_last_version(version: &Version) {
    let path = last_version_path();
    if let Some(dir) = path.parent() {
        let _ = crate::os::private_dir().create(dir);
    }
    let _ = std::fs::write(path, version.to_string());
}

// ───────────────────────── Cliente HTTPS mínimo ─────────────────────────

/// `https://host[:puerto]/ruta` → `(host, puerto, ruta)`. Solo admite HTTPS.
fn split_https_url(url: &str) -> Result<(&str, u16, &str), String> {
    let rest = url.strip_prefix("https://").ok_or_else(|| "only https URLs are supported".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(ix) => rest.split_at(ix),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "invalid port".to_string())?),
        None => (authority, 443),
    };
    if host.is_empty() || host.contains(['\r', '\n', ' ']) || path.contains(['\r', '\n']) {
        return Err("invalid URL".into());
    }
    Ok((host, port, path))
}

fn tls_connect(host: &str, port: u16) -> Result<native_tls::TlsStream<TcpStream>, String> {
    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let per_addr = if addrs.len() > 1 { Duration::from_secs(4) } else { CONNECT_TIMEOUT };
    let mut last_err = None;
    let sock = addrs
        .iter()
        .find_map(|addr| {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            TcpStream::connect_timeout(addr, per_addr.min(left)).map_err(|e| last_err = Some(e)).ok()
        })
        .ok_or_else(|| {
            let reason = last_err.map_or_else(|| "no addresses".into(), |e| e.to_string());
            format!("{host}:{port}: {reason}")
        })?;
    let _ = sock.set_nodelay(true);
    let _ = sock.set_read_timeout(Some(IO_TIMEOUT));
    let _ = sock.set_write_timeout(Some(IO_TIMEOUT));
    let tls = native_tls::TlsConnector::builder()
        .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
        .build()
        .map_err(|e| e.to_string())?;
    tls.connect(host, sock).map_err(|e| e.to_string())
}

fn http_get(
    url: &str,
    headers: &[(&str, &str)],
    max: usize,
    progress: &mut dyn FnMut(usize, Option<usize>),
) -> Result<Vec<u8>, String> {
    let origin_host = split_https_url(url)?.0.to_string();
    let mut current = url.to_string();
    for _ in 0..=5 {
        let (host, port, path) = split_https_url(&current)?;
        let same_host = host.eq_ignore_ascii_case(&origin_host);
        let mut head = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Midterm/{}\r\nConnection: close\r\n",
            env!("CARGO_PKG_VERSION")
        );
        for (name, value) in headers {
            if !same_host && name.eq_ignore_ascii_case("authorization") {
                continue;
            }
            let clean_name: String = name.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            let clean_val: String = value.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            head.push_str(&format!("{clean_name}: {clean_val}\r\n"));
        }
        head.push_str("\r\n");

        let mut stream = tls_connect(host, port)?;
        stream.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        let resp = read_http_response(&mut stream, max, progress)?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.location {
                current = if loc.starts_with('/') {
                    if port == 443 {
                        format!("https://{host}{loc}")
                    } else {
                        format!("https://{host}:{port}{loc}")
                    }
                } else {
                    loc
                };
                continue;
            }
        }
        if !(200..300).contains(&resp.status) {
            return Err(format!("HTTP {}: {}", resp.status, http_error_message(&resp.body)));
        }
        return Ok(resp.body);
    }
    Err("too many redirects".into())
}

struct HttpResponse {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

struct HttpHead {
    status: u16,
    body_start: usize,
    content_length: Option<usize>,
    chunked: bool,
    location: Option<String>,
}

fn parse_http_head(buf: &[u8]) -> Result<Option<HttpHead>, String> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { return Ok(None) };
    let text = std::str::from_utf8(&buf[..end]).map_err(|_| "invalid HTTP headers".to_string())?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status: {status_line}"))?;
    let (mut content_length, mut chunked, mut location) = (None, false, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse().map_err(|_| "invalid Content-Length".to_string())?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().contains("chunked");
        } else if name.eq_ignore_ascii_case("location") && !value.is_empty() {
            location = Some(value.to_string());
        }
    }
    Ok(Some(HttpHead { status, body_start: end + 4, content_length, chunked, location }))
}

fn read_http_response(
    stream: &mut impl Read,
    max: usize,
    progress: &mut dyn FnMut(usize, Option<usize>),
) -> Result<HttpResponse, String> {
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut chunk = [0u8; 16 * 1024];
    let mut parsed: Option<HttpHead> = None;
    let mut chunks = Chunks::default();
    loop {
        if parsed.is_none() {
            if let Some(h) = parse_http_head(&buf)? {
                if h.content_length.is_some_and(|len| len > max) {
                    return Err("response too large".into());
                }
                parsed = Some(h);
            } else if buf.len() > 64 * 1024 {
                return Err("HTTP headers too large".into());
            }
        }
        if let Some(h) = &parsed {
            let done = chunks.consume(h, &mut buf, max)?;
            if h.location.is_none() {
                let got = if h.chunked { chunks.written } else { buf.len() - h.body_start };
                progress(h.content_length.map_or(got, |total| got.min(total)), h.content_length);
            }
            if let Some(body) = done {
                return Ok(HttpResponse { status: h.status, location: h.location.clone(), body });
            }
        }
        if buf.len() > max.saturating_add(64 * 1024) {
            return Err("response too large".into());
        }
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() != io::ErrorKind::UnexpectedEof => return Err(e.to_string()),
            _ => {
                let h = parsed.ok_or_else(|| "connection closed before headers".to_string())?;
                if h.chunked || h.content_length.is_some() {
                    return Err("connection closed mid-response".into());
                }
                if buf.len() - h.body_start > max {
                    return Err("response too large".into());
                }
                return Ok(HttpResponse { status: h.status, location: h.location, body: buf[h.body_start..].to_vec() });
            },
        }
    }
}

#[derive(Default)]
struct Chunks {
    cursor: usize,
    scan: usize,
    written: usize,
    pending: Option<usize>,
    trailers: bool,
}

impl Chunks {
    fn consume(&mut self, head: &HttpHead, buf: &mut Vec<u8>, max: usize) -> Result<Option<Vec<u8>>, String> {
        let start = head.body_start;
        if matches!(head.status, 100..=199 | 204 | 304) {
            return Ok(Some(Vec::new()));
        }
        if !head.chunked {
            return Ok(head
                .content_length
                .filter(|&len| len <= buf.len() - start)
                .map(|len| buf[start..start + len].to_vec()));
        }
        self.cursor = self.cursor.max(start);
        loop {
            if let Some(size) = self.pending {
                let end = self.cursor.checked_add(size).and_then(|n| n.checked_add(2)).ok_or("response too large")?;
                if end > buf.len() {
                    return Ok(None);
                }
                if &buf[end - 2..end] != b"\r\n" {
                    return Err("malformed HTTP chunk".into());
                }
                buf.copy_within(self.cursor..end - 2, self.written);
                self.written += size;
                self.cursor = end;
                self.pending = None;
            }
            self.scan = self.scan.max(self.cursor);
            let Some(offset) = buf[self.scan..].windows(2).position(|w| w == b"\r\n") else {
                self.scan = self.cursor.max(buf.len().saturating_sub(1));
                if buf.len() - self.cursor > 64 * 1024 {
                    return Err("HTTP chunk header too large".into());
                }
                return Ok(None);
            };
            let end = self.scan + offset;
            let line = &buf[self.cursor..end];
            self.cursor = end + 2;
            if self.trailers {
                if line.is_empty() {
                    let mut body = std::mem::take(buf);
                    body.truncate(self.written);
                    return Ok(Some(body));
                }
                continue;
            }
            let size = line.split(|&b| b == b';').next().unwrap_or_default();
            let size = std::str::from_utf8(size)
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|s| usize::from_str_radix(s, 16).ok())
                .ok_or_else(|| "invalid chunk size".to_string())?;
            if size > max - self.written {
                return Err("response too large".into());
            }
            if size == 0 {
                self.trailers = true;
            } else {
                self.pending = Some(size);
            }
        }
    }
}

fn http_error_message(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Msg {
        message: String,
    }
    serde_json::from_slice::<Msg>(body)
        .map(|m| m.message)
        .unwrap_or_else(|_| String::from_utf8_lossy(body).trim().chars().take(160).collect())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn cmd_output(cmd: &mut Command) -> Result<String, String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(unix)]
fn run_cmd(cmd: &mut Command) -> Result<(), String> {
    cmd_output(cmd).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn gh(tag: &str, assets: &[&str]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            html_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
            body: Some("## New\n\n- faster startup\n\n## Fixes\n\n* fix scroll\n\n## Install\n\n- ignored\n".into()),
            draft: false,
            prerelease: false,
            published_at: Some("2027-01-01T10:00:00Z".into()),
            assets: assets
                .iter()
                .map(|n| GitHubAsset { name: (*n).into(), browser_download_url: format!("https://example.com/{n}") })
                .collect(),
        }
    }

    #[test]
    fn compares_versions() {
        assert!(v("0.3.0") > v("0.2.9"));
        assert!(v("v0.10.0") > v("0.9.1"));
        assert!(v("1.0.0") > v("1.0.0-beta.2"));
        assert!(v("1.0.0-beta.2") > v("1.0.0-beta.1"));
        assert_eq!(v("v1.2.3"), v("1.2.3"));
        assert_eq!(v("1.2.3-rc.1").to_string(), "1.2.3-rc.1");
        for bad in ["", "1.2", "1.2.3.4", "a.b.c", "nightly", "01.2.3", "+1.2.3", "1.2.3-", "1.2.3-../x"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn selects_assets_for_every_operating_system() {
        let assets = [
            "Midterm-0.3.0-macos-arm64.zip",
            "Midterm-0.3.0-macos-arm64.zip.sha256",
            "Midterm-0.3.0-windows-x64.msi",
            "Midterm-0.3.0-windows-x64.exe",
            "Midterm-0.3.0-windows-arm64.msi",
            "Midterm-0.3.0-windows-arm64.exe",
            "SHA256SUMS-windows",
            "SHA256SUMS-windows.asc",
            "Midterm-0.3.0-x86_64.AppImage",
            "midterm-0.3.0-linux-x86_64.tar.gz",
            "Midterm-0.3.0-aarch64.AppImage",
            "midterm-0.3.0-linux-aarch64.tar.gz",
            "SHA256SUMS",
            "SHA256SUMS.asc",
        ];
        // macOS
        let mac =
            newer_release(gh("v0.3.0", &assets), &v("0.2.0"), Platform::MacArm64, Some(InstallKind::MacApp)).unwrap();
        let pkg = mac.package.unwrap();
        assert_eq!(pkg.filename, "Midterm-0.3.0-macos-arm64.zip");
        assert!(pkg.single_checksum);
        // Windows MSI & Portable (x64 + arm64)
        let win_msi =
            newer_release(gh("v0.3.0", &assets), &v("0.2.0"), Platform::WindowsX64, Some(InstallKind::WindowsMsi))
                .unwrap();
        assert_eq!(win_msi.package.unwrap().filename, "Midterm-0.3.0-windows-x64.msi");
        let win_exe = newer_release(
            gh("v0.3.0", &assets),
            &v("0.2.0"),
            Platform::WindowsArm64,
            Some(InstallKind::WindowsPortable),
        )
        .unwrap();
        let pkg = win_exe.package.unwrap();
        assert_eq!(pkg.filename, "Midterm-0.3.0-windows-arm64.exe");
        assert!(!pkg.single_checksum);
        // Linux AppImage & Tarball (x86_64 + aarch64)
        let lin_app =
            newer_release(gh("v0.3.0", &assets), &v("0.2.0"), Platform::LinuxX86_64, Some(InstallKind::LinuxAppImage))
                .unwrap();
        assert_eq!(lin_app.package.unwrap().filename, "Midterm-0.3.0-x86_64.AppImage");
        let lin_tar =
            newer_release(gh("v0.3.0", &assets), &v("0.2.0"), Platform::LinuxAarch64, Some(InstallKind::LinuxTarball))
                .unwrap();
        assert_eq!(lin_tar.package.unwrap().filename, "midterm-0.3.0-linux-aarch64.tar.gz");
        // Sin activos publicados todavía: sigue anunciando la release para abrirla en el navegador.
        let bare =
            newer_release(gh("v0.3.0", &[]), &v("0.2.0"), Platform::MacArm64, Some(InstallKind::MacApp)).unwrap();
        assert!(bare.package.is_none());
        assert!(bare.page.ends_with("/v0.3.0"));
        // Misma versión o borrador/beta: nada.
        assert!(newer_release(gh("v0.2.0", &assets), &v("0.2.0"), Platform::MacArm64, None).is_none());
        let mut pre = gh("v0.3.0", &assets);
        pre.prerelease = true;
        assert!(newer_release(pre, &v("0.2.0"), Platform::MacArm64, None).is_none());
        assert!(newer_release(gh("v0.3.0-rc.1", &assets), &v("0.2.0"), Platform::MacArm64, None).is_none());
    }

    #[test]
    fn unsigned_manifest_never_enables_automatic_installation() {
        for (platform, kind, file, sums) in [
            (Platform::WindowsX64, InstallKind::WindowsMsi, "Midterm-0.3.0-windows-x64.msi", "SHA256SUMS-windows"),
            (Platform::LinuxAarch64, InstallKind::LinuxAppImage, "Midterm-0.3.0-aarch64.AppImage", "SHA256SUMS"),
        ] {
            let release = newer_release(gh("v0.3.0", &[file, sums]), &v("0.2.0"), platform, Some(kind)).unwrap();
            assert!(release.package.is_none());
            assert!(release.download_url.unwrap().ends_with(file));
        }
    }

    #[test]
    fn parses_single_and_multi_checksum_files() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), hash);
        assert_eq!(
            expected_sha256(&format!("{hash}  Midterm-0.3.0-macos-arm64.zip\n"), "Midterm-0.3.0-macos-arm64.zip", true)
                .as_deref(),
            Some(hash)
        );
        let sums = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  other.exe\n\
             {hash}  Midterm-0.3.0-windows-x64.msi\n"
        );
        assert_eq!(expected_sha256(&sums, "Midterm-0.3.0-windows-x64.msi", false).as_deref(), Some(hash));
        assert_eq!(expected_sha256(&sums, "missing.msi", false), None);
        assert_eq!(expected_sha256(&sums.repeat(2), "Midterm-0.3.0-windows-x64.msi", false), None);
        assert_eq!(expected_sha256(hash, "midterm.zip", true).as_deref(), Some(hash));
        assert_eq!(expected_sha256(&format!("{hash} *midterm.zip"), "midterm.zip", true).as_deref(), Some(hash));
        for bad in [format!("{hash} other.zip"), format!("{hash}midterm.zip"), format!("{hash}\n{hash}")] {
            assert!(expected_sha256(&bad, "midterm.zip", true).is_none());
        }
    }

    #[test]
    fn stages_are_private_and_independent() {
        let root = tempfile::tempdir().unwrap();
        let first = new_stage(root.path()).unwrap();
        let second = new_stage(root.path()).unwrap();
        let file = first.path().join("midterm-new.exe");
        std::fs::write(&file, b"test").unwrap();
        assert_eq!(stage_for(root.path(), &file).as_deref(), Some(first.path()));
        assert!(stage_for(root.path(), first.path()).is_none());
        let traversal = first.path().join("..").join(second.path().file_name().unwrap()).join(".midterm-stage");
        assert!(stage_for(root.path(), &traversal).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            assert_eq!(first.path().metadata().unwrap().permissions().mode() & 0o077, 0);
            symlink(second.path(), first.path().join("other")).unwrap();
            assert!(stage_for(root.path(), &first.path().join("other/.midterm-stage")).is_none());
            symlink(&file, first.path().join("link")).unwrap();
            assert!(stage_for(root.path(), &first.path().join("link")).is_none());
        }
        std::fs::remove_file(first.path().join(".midterm-stage")).unwrap();
        assert!(stage_for(root.path(), &file).is_none());
        drop(first);
        assert!(!file.exists());
        assert!(second.path().join(".midterm-stage").is_file());
    }

    #[test]
    #[ignore = "MIDTERM_TEST_PACKAGES must point to a complete, signed release"]
    fn stages_real_release_packages_without_installing() {
        let dir = PathBuf::from(std::env::var_os("MIDTERM_TEST_PACKAGES").unwrap());
        let version = Version::current();
        let scratch = tempfile::tempdir().unwrap();
        let read = |file: &str| std::fs::read(dir.join(file)).unwrap();
        let signed = |sums: &str, file: &str| {
            let manifest = read(sums);
            let stage = new_stage(scratch.path()).unwrap();
            signature::verify(stage.path(), &manifest, &read(&format!("{sums}.asc"))).unwrap();
            let hash = expected_sha256(std::str::from_utf8(&manifest).unwrap(), file, false).unwrap();
            let bytes = read(file);
            assert!(hash.eq_ignore_ascii_case(&sha256_hex(&bytes)));
            bytes
        };
        for arch in ["x64", "arm64"] {
            let name = format!("Midterm-{version}-windows-{arch}");
            let exe = signed("SHA256SUMS-windows", &format!("{name}.exe"));
            assert!(verify_windows_pe(&exe, arch == "arm64"));
            let msi = format!("{name}.msi");
            let stage = new_stage(scratch.path()).unwrap();
            let path = prepare_windows_msi(&signed("SHA256SUMS-windows", &msi), &msi, stage.path()).unwrap();
            assert_eq!(stage_for(scratch.path(), &path).as_deref(), Some(stage.path()));
        }
        #[cfg(target_os = "macos")]
        {
            let name = format!("Midterm-{version}-macos-arm64.zip");
            let zip = read(&name);
            let sums = read(&format!("{name}.sha256"));
            assert_eq!(expected_sha256(std::str::from_utf8(&sums).unwrap(), &name, true), Some(sha256_hex(&zip)));
            let stage = new_stage(scratch.path()).unwrap();
            let app = prepare_macos(&zip, &version, stage.path()).unwrap();
            assert_eq!(stage_for(scratch.path(), &app).as_deref(), Some(stage.path()));
        }
        #[cfg(target_os = "linux")]
        {
            let arch = std::env::consts::ARCH;
            let stage = new_stage(scratch.path()).unwrap();
            let app = signed("SHA256SUMS", &format!("Midterm-{version}-{arch}.AppImage"));
            let image = prepare_linux_appimage(&app, stage.path()).unwrap();
            assert_eq!(stage_for(scratch.path(), &image).as_deref(), Some(stage.path()));
            let tar = signed("SHA256SUMS", &format!("midterm-{version}-linux-{arch}.tar.gz"));
            let bin = prepare_linux_tarball(&tar, &version, stage.path()).unwrap();
            assert_eq!(stage_for(scratch.path(), &bin).as_deref(), Some(stage.path()));
        }
    }

    #[test]
    fn reads_notes_and_highlights_skipping_install() {
        let notes = "## New\n\n- faster startup\n- tabs\n\n## Fixes\n\n* fix scroll\n\n## Install\n\n- brew install\n";
        assert_eq!(
            note_sections(notes),
            [("New".into(), vec!["faster startup".into(), "tabs".into()]), ("Fixes".into(), vec!["fix scroll".into()]),]
        );
        assert_eq!(highlights(notes), ["• Faster startup", "• Tabs", "• Fix scroll"]);
    }

    #[test]
    fn collects_changes_between_versions() {
        let list = ["v0.1.0", "v0.4.0", "v0.2.0", "v0.3.0", "v0.5.0"].map(|tag| gh(tag, &[]));
        let out = select_changes(list.into(), &v("0.1.0"), &v("0.4.0"));
        let versions: Vec<_> = out.iter().map(|c| c.version.to_string()).collect();
        assert_eq!(versions, ["0.4.0", "0.3.0", "0.2.0"]);
        assert_eq!(out[0].date.as_deref(), Some("2027-01-01"));
    }

    #[test]
    fn parses_http_chunked_and_content_length() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        let mut got = (0, None);
        let r = read_http_response(&mut &raw[..], 1024, &mut |g, t| got = (g, t)).unwrap();
        assert_eq!((r.status, r.body.as_slice(), got), (200, &b"hello"[..], (5, Some(5))));

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nMidt\r\n3\r\nerm\r\n0\r\n\r\n";
        let r = read_http_response(&mut &chunked[..], 1024, &mut |_, _| {}).unwrap();
        assert_eq!(r.body, b"Midterm");
    }

    #[test]
    fn detects_blockers_and_macos_minimums() {
        assert_eq!(install_blocker(None), Some(S::UpdateBlockerDev));
        let translocated = Target {
            kind: InstallKind::MacApp,
            path: PathBuf::from("/private/var/folders/x/AppTranslocation/ABC/d/Midterm.app"),
        };
        assert_eq!(install_blocker(Some(&translocated)), Some(S::UpdateBlockerTranslocation));
        let pkg = Target { kind: InstallKind::LinuxPackage, path: PathBuf::from("/usr/bin/midterm") };
        assert_eq!(install_blocker(Some(&pkg)), Some(S::UpdateBlockerSystemPkg));
        assert!(macos_at_least("27.1", "27.0"));
        assert!(!macos_at_least("26.4", "27.0"));
    }

    #[test]
    fn validates_windows_pe_headers() {
        let mut pe = vec![0u8; 256];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        pe[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[0x40 + 24 + 68..0x40 + 24 + 70].copy_from_slice(&2u16.to_le_bytes());
        assert!(verify_windows_pe(&pe, false));
        assert!(!verify_windows_pe(&pe, true));
        pe[0x44..0x46].copy_from_slice(&0xaa64u16.to_le_bytes());
        assert!(verify_windows_pe(&pe, true));
    }

    #[test]
    fn tracks_upgraded_version_without_triggering_on_fresh_install() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("last-version");
        assert_eq!(check_upgraded_from_in(&file, &v("0.2.0")), None);
        assert_eq!(check_upgraded_from_in(&file, &v("0.2.0")), None);
        assert_eq!(check_upgraded_from_in(&file, &v("0.3.0")), Some(v("0.2.0")));
        assert_eq!(check_upgraded_from_in(&file, &v("0.3.0")), None);
    }
}
