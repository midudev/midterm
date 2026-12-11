//! Linux (y WSL): sin un sitio único donde preguntar, se mira lo que suele haber (GNOME,
//! `/etc/default/locale`, `/proc`) y, si no está, lo de siempre.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopBuilder;
use winit::keyboard::ModifiersState;

use crate::pane::UserEvent;

/// Nada que ajustar: winit elige Wayland si lo hay (WSLg lo tiene) y si no, X11.
pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {}

/// Al salir no queda nada que cerrar: cerrar cada terminal manda SIGHUP a sus procesos, y lo
/// que se separa de ella (`nohup`, `setsid`) es del sistema, no de midterm.
pub fn close_leftovers(_grace: Duration) {}

/// GNOME con las animaciones apagadas (Accesibilidad › Reducir animación). Se pregunta una vez:
/// lanza `gsettings`, que puede no estar (WSL, otros escritorios), y entonces no.
pub fn reduce_motion() -> bool {
    static REDUCED: OnceLock<bool> = OnceLock::new();
    *REDUCED.get_or_init(|| {
        let out = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .stderr(std::process::Stdio::null())
            .output();
        out.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "false")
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

/// Los modificadores tal como los entiende la app, que piensa en los atajos de macOS. En Linux
/// ⌘ es la tecla Super (la de Windows), pero el escritorio se queda muchas combinaciones con ella
/// y en WSL es de Windows: Ctrl+Mayús hace de ⌘ (como en las demás terminales de Linux) y
/// Ctrl+Mayús+Alt, de ⌘⇧. También para el ratón: Ctrl+Mayús+clic abre un enlace, como en kitty.
pub fn app_mods(mods: ModifiersState) -> ModifiersState {
    let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
    if !mods.contains(ctrl_shift) || mods.super_key() {
        return mods;
    }
    let mut out = ModifiersState::SUPER;
    if mods.alt_key() {
        out |= ModifiersState::SHIFT;
    }
    out
}

/// Los modificadores de un atajo escrito a la manera de macOS («⇧⌘T», en cualquier orden) en
/// Linux (ver `app_mods` y `menu/linux.rs`), y la tecla que queda. ⌃⌘F, pantalla completa, es F11.
fn linux_keys(keys: &str) -> Option<(Vec<&'static str>, &str)> {
    let rest = keys.trim_start_matches(['⌘', '⇧', '⌥', '⌃']);
    let mods = &keys[..keys.len() - rest.len()];
    if mods.is_empty() {
        return None;
    }
    let has = |c| mods.contains(c);
    let (cmd, shift, alt, ctrl) = (has('⌘'), has('⇧'), has('⌥'), has('⌃'));
    if cmd && ctrl && rest.eq_ignore_ascii_case("f") {
        return Some((Vec::new(), "F11"));
    }
    let names = match (cmd, shift, alt || ctrl) {
        (true, true, _) => vec!["Ctrl", "Shift", "Alt"],
        (true, false, true) => vec!["Ctrl", "Alt"],
        (true, false, false) => vec!["Ctrl", "Shift"],
        (false, ..) => [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect(),
    };
    Some((names, rest))
}

/// Un atajo («⇧⌘T») para dibujarlo en teclas (`Ctx::keys`), con los modificadores de Linux:
/// «ctrl ⇧ alt T» (las palabras en minúscula son una tecla con su nombre).
pub fn key_caps(keys: &str) -> std::borrow::Cow<'_, str> {
    let Some((names, rest)) = linux_keys(keys) else { return keys.into() };
    let mut out: Vec<&str> = names.iter().map(|n| if *n == "Shift" { "⇧" } else if *n == "Ctrl" { "ctrl" } else { "alt" }).collect();
    out.push(rest);
    out.join(" ").into()
}

/// Un atajo («⇧⌘T») escrito como texto, con los modificadores de Linux: «Ctrl+Shift+Alt+T».
pub fn key_label(keys: &str) -> std::borrow::Cow<'_, str> {
    let Some((mut names, rest)) = linux_keys(keys) else { return keys.into() };
    names.push(rest);
    names.join("+").into()
}

/// La ruta con la que se registra midterm en los agentes (su servidor MCP), si está instalado:
/// la del AppImage (`APPIMAGE`: lo de dentro se monta en una carpeta distinta cada vez) o la del
/// binario, salvo si es uno de `target/` mientras se desarrolla.
pub fn installed_exe() -> Option<PathBuf> {
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    if let Some(p) = appimage.filter(|p| p.is_absolute() && p.is_file()) {
        return Some(p);
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    installed(&exe).then_some(exe)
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
    fn shortcuts_in_linux_terms() {
        assert_eq!(key_label("⌘T"), "Ctrl+Shift+T");
        assert_eq!(key_label("⇧⌘T"), "Ctrl+Shift+Alt+T");
        assert_eq!(key_label("⌥⌘D"), "Ctrl+Alt+D");
        assert_eq!(key_label("⌃⌘F"), "F11");
        assert_eq!(key_label("esc"), "esc");
        assert_eq!(key_caps("⇧⌘F"), "ctrl ⇧ alt F");
        assert_eq!(key_caps("⌘,"), "ctrl ⇧ ,");
        assert_eq!(key_caps("⌃⇧⇥"), "ctrl ⇧ ⇥");
    }

    #[test]
    fn reads_the_system_language() {
        assert_eq!(lang_in("LANG=es_ES.UTF-8\n").as_deref(), Some("es_ES"));
        assert_eq!(lang_in("# x\nLANG=\"en_GB.UTF-8\"\nLC_TIME=x").as_deref(), Some("en_GB"));
        assert_eq!(lang_in("LANG=C.UTF-8"), None);
        assert_eq!(lang_in("LC_ALL=x"), None);
    }

    #[test]
    fn ctrl_shift_is_cmd() {
        let m = |s: &[ModifiersState]| s.iter().fold(ModifiersState::empty(), |a, b| a | *b);
        use ModifiersState as M;
        assert_eq!(app_mods(m(&[M::CONTROL, M::SHIFT])), M::SUPER);
        assert_eq!(app_mods(m(&[M::CONTROL, M::SHIFT, M::ALT])), M::SUPER | M::SHIFT);
        assert_eq!(app_mods(M::CONTROL), M::CONTROL);
        assert_eq!(app_mods(m(&[M::CONTROL, M::ALT])), m(&[M::CONTROL, M::ALT]));
        assert_eq!(app_mods(m(&[M::SUPER, M::SHIFT])), m(&[M::SUPER, M::SHIFT]));
    }

    #[test]
    fn idle_counts_from_the_last_touch() {
        touched();
        assert!(idle_seconds() < 1.0);
    }
}
