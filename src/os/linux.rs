//! Linux (y WSL): sin un sitio único donde preguntar, se mira lo que suele haber (GNOME,
//! `/etc/default/locale`, `/proc`) y, si no está, lo de siempre.

mod trash;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopBuilder;

use crate::pane::UserEvent;

/// Nada que ajustar: winit elige Wayland si lo hay (WSLg lo tiene) y si no, X11.
pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {}

/// Al salir no queda nada que cerrar: cerrar cada terminal manda SIGHUP a sus procesos, y lo
/// que se separa de ella (`nohup`, `setsid`) es del sistema, no de midterm.
pub fn close_leftovers(_grace: Duration, _spare: Option<u32>) {}

/// A la papelera del escritorio. Nunca lo borra: si no puede, el fichero se queda donde está.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    trash::trash(path).map_err(|e| e.to_string())
}

/// GNOME con las animaciones apagadas (Accesibilidad › Reducir animación). Se pregunta una vez:
/// lanza `gsettings`, que puede no estar (WSL, otros escritorios), y entonces no.
pub fn reduce_motion() -> bool {
    static REDUCED: OnceLock<bool> = OnceLock::new();
    *REDUCED.get_or_init(|| {
        let mut cmd = std::process::Command::new("gsettings");
        cmd.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
        // Sin un D-Bus que conteste puede no acabar, y se pregunta antes del primer frame.
        let out = platform::output_within(&mut cmd, Duration::from_secs(1));
        out.is_some_and(|o| String::from_utf8_lossy(&o).trim() == "false")
    })
}

/// El idioma del sistema (`es_ES`) cuando no viene en `LANG`: el de `/etc/default/locale`
/// (Debian, Ubuntu, WSL) o `/etc/locale.conf` (el resto).
pub fn locale() -> Option<String> {
    ["/etc/default/locale", "/etc/locale.conf"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok().and_then(|text| lang_in(&text)))
}

fn lang_in(text: &str) -> Option<String> {
    let value = text.lines().find_map(|l| l.trim().strip_prefix("LANG="))?;
    let value = value.trim().trim_matches('"').trim_matches('\'');
    // `es_ES.UTF-8` → `es_ES`, como `AppleLocale`.
    let base = value.split(['.', '@']).next()?;
    (!base.is_empty() && base != "C" && base != "POSIX").then(|| base.to_string())
}

/// El nombre de esta máquina.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Última vez que se tocó una ventana de midterm, en milisegundos desde `START`.
static LAST_INPUT: AtomicU64 = AtomicU64::new(0);

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Se ha usado el teclado o el ratón en una ventana de midterm.
pub fn touched() {
    LAST_INPUT.store(start().elapsed().as_millis() as u64, Ordering::Relaxed);
}

/// Segundos desde la última vez que se tocó midterm. Linux no tiene una forma común de saberlo
/// de todo el escritorio (X11, cada compositor de Wayland y WSLg lo cuentan a su manera), así que
/// se cuenta lo de midterm: si estás en otra app, para midterm estás fuera.
pub fn idle_seconds() -> f64 {
    let now = start().elapsed().as_millis() as u64;
    now.saturating_sub(LAST_INPUT.load(Ordering::Relaxed)) as f64 / 1000.0
}

/// La ruta con la que se registra midterm en los agentes (su servidor MCP), si está instalado:
/// la del AppImage (`APPIMAGE`: lo de dentro se monta en una carpeta distinta cada vez) o la del
/// binario, salvo si es uno de `target/` mientras se desarrolla.
pub fn installed_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    appimage_for(&exe).or_else(|| installed(&exe).then_some(exe))
}

/// Una aplicación ajena puede dejar APPDIR y APPIMAGE en el entorno de sus hijos.
/// Solo corresponden a Midterm si el binario está en su ruta dentro del montaje.
pub fn appimage_for(exe: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let app = PathBuf::from(std::env::var_os("APPIMAGE")?);
    let dir = PathBuf::from(std::env::var_os("APPDIR")?);
    if !dir.is_absolute() || !app.is_absolute() || exe != dir.canonicalize().ok()?.join("usr/bin/midterm") {
        return None;
    }
    let meta = app.metadata().ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(app)
}

fn installed(exe: &Path) -> bool {
    !exe.components().any(|c| c.as_os_str() == "target")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_binaries_but_not_builds() {
        assert!(installed(Path::new("/usr/bin/midterm")));
        assert!(installed(Path::new("/home/a/.local/bin/midterm")));
        assert!(!installed(Path::new("/home/a/midterm/target/release/midterm")));
    }

    #[test]
    fn reads_the_system_language() {
        assert_eq!(lang_in("LANG=es_ES.UTF-8\n").as_deref(), Some("es_ES"));
        assert_eq!(lang_in("# x\nLANG=\"en_GB.UTF-8\"\nLC_TIME=x").as_deref(), Some("en_GB"));
        assert_eq!(lang_in("LANG=C.UTF-8"), None);
        assert_eq!(lang_in("LC_ALL=x"), None);
    }

    #[test]
    fn idle_counts_from_the_last_touch() {
        touched();
        assert!(idle_seconds() < 1.0);
    }
}
