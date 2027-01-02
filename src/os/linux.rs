//! Linux (and WSL): without a single central API, checks the usual places (GNOME,
//! `/etc/default/locale`, `/proc`) and falls back to defaults if unavailable.

mod trash;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use winit::event_loop::EventLoopBuilder;

use crate::pane::UserEvent;

/// Nothing to configure: winit picks Wayland when available (WSLg has it), otherwise X11.
pub fn event_loop(_builder: &mut EventLoopBuilder<UserEvent>, _background: bool) {}

/// Plays the desktop's bell sound if `canberra-gtk-play` is installed. One at a time.
pub fn beep() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PLAYING: AtomicBool = AtomicBool::new(false);
    if PLAYING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let _ = std::process::Command::new("canberra-gtk-play")
            .args(["-i", "bell"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        PLAYING.store(false, Ordering::Release);
    });
}

/// Nothing left to close on exit: closing each terminal sends SIGHUP to its processes, and
/// anything detached from it (`nohup`, `setsid`) belongs to the OS, not midterm.
pub fn close_leftovers(_grace: Duration, _spare: Option<u32>) {}

/// Moves to the desktop trash. Never deletes permanently: on failure the file stays in place.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    trash::trash(path).map_err(|e| e.to_string())
}

/// GNOME with animations disabled (Accessibility › Reduce Animation). Queried once via
/// `gsettings`, which may be absent (WSL, other desktops), defaulting to false.
pub fn reduce_motion() -> bool {
    static REDUCED: OnceLock<bool> = OnceLock::new();
    *REDUCED.get_or_init(|| {
        let mut cmd = std::process::Command::new("gsettings");
        cmd.args(["get", "org.gnome.desktop.interface", "enable-animations"]);
        // Without a responding D-Bus session this can hang, and it runs before the first frame.
        let out = platform::output_within(&mut cmd, Duration::from_secs(1));
        out.is_some_and(|o| String::from_utf8_lossy(&o).trim() == "false")
    })
}

/// System locale (`es_ES`) when `LANG` is unset: read from `/etc/default/locale` (Debian, Ubuntu,
/// WSL) or `/etc/locale.conf` (others).
pub fn locale() -> Option<String> {
    ["/etc/default/locale", "/etc/locale.conf"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok().and_then(|text| lang_in(&text)))
}

/// UI language for apps: from session env (`LC_ALL`, `LC_MESSAGES`, `LANG`) or, if unset, the
/// system locale.
pub fn ui_locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .or_else(locale)
}

fn lang_in(text: &str) -> Option<String> {
    let value = text.lines().find_map(|l| l.trim().strip_prefix("LANG="))?;
    let value = value.trim().trim_matches('"').trim_matches('\'');
    // `es_ES.UTF-8` → `es_ES`, matching `AppleLocale`.
    let base = value.split(['.', '@']).next()?;
    (!base.is_empty() && base != "C" && base != "POSIX").then(|| base.to_string())
}

/// Hostname of this machine.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Last time a midterm window received input, in milliseconds since `START`.
static LAST_INPUT: AtomicU64 = AtomicU64::new(0);

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Records keyboard or mouse activity in a midterm window.
pub fn touched() {
    LAST_INPUT.store(start().elapsed().as_millis() as u64, Ordering::Relaxed);
}

/// Seconds since midterm last received input. Linux has no desktop-wide idle API common across
/// X11, Wayland compositors, and WSLg, so we track midterm's own input: when you're in another
/// app, midterm considers you away.
pub fn idle_seconds() -> f64 {
    let now = start().elapsed().as_millis() as u64;
    now.saturating_sub(LAST_INPUT.load(Ordering::Relaxed)) as f64 / 1000.0
}

/// Executable path registered in agents (MCP server) when installed: the AppImage path
/// (`APPIMAGE`, since its mount directory changes on every run) or the binary path, excluding
/// development builds under `target/`.
pub fn installed_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    appimage_for(&exe).or_else(|| installed(&exe).then_some(exe))
}

/// An unrelated AppImage can leave APPDIR and APPIMAGE in its children's environment.
/// They only refer to Midterm if the binary matches its path inside the mount.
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
