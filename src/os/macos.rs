//! macOS: queries AppKit, Foundation, and CoreGraphics.

use std::time::Duration;

use winit::event_loop::EventLoopBuilder;
use winit::keyboard::ModifiersState;

use crate::pane::UserEvent;

mod coalition;

/// macOS event-loop setup: disables winit's default menu (midterm installs its own in `menu`)
/// and brings the app to the front except during background tests.
pub fn event_loop(builder: &mut EventLoopBuilder<UserEvent>, background: bool) {
    use winit::platform::macos::EventLoopBuilderExtMacOS;
    builder.with_default_menu(false);
    builder.with_activate_ignoring_other_apps(!background);
}

/// On exit: processes still running from panes (`nohup`, agent daemons) would leave the app in
/// the Dock as "running in background" even after this process exits (see `coalition`).
/// `spare` is a pending update helper that must keep running to install the update.
pub fn close_leftovers(grace: Duration, spare: Option<u32>) {
    coalition::close(grace, spare);
}

/// Moves to the Finder Trash. Never deletes permanently: if unavailable (e.g. a volume without
/// Trash), the file stays in place.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSURL};
    let url = NSURL::from_file_path(path).ok_or("path")?;
    let trashed = NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None);
    trashed.map_err(|e| e.localizedDescription().to_string())
}

/// "Reduce motion" in System Settings › Accessibility › Display.
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// System language and region (`es_ES`) from `AppleLocale` in global defaults: equivalent to
/// `defaults read -g AppleLocale`, without spawning a process (~7 ms on the main thread when
/// opening the first tab).
pub fn locale() -> Option<String> {
    use objc2_foundation::{NSString, NSUserDefaults};
    // App defaults fall back to global defaults (`-g`), where `AppleLocale` lives.
    let value = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str("AppleLocale"));
    value.map(|s| s.to_string())
}

/// UI language for apps.
pub fn ui_locale() -> Option<String> {
    locale()
}

/// Network hostname of this machine (`MacBook-Pro.local`).
pub fn hostname() -> String {
    objc2_foundation::NSProcessInfo::processInfo().hostName().to_string()
}

/// Plays the macOS alert sound (used when `bell = "sound"`).
pub fn beep() {
    ffi::appkit::beep();
}

/// Seconds since the last keyboard or mouse input in this session, in any app.
pub fn idle_seconds() -> f64 {
    ffi::idle::seconds()
}

/// Records keyboard or mouse input in a midterm window. macOS already tracks this itself.
pub fn touched() {}

/// Modifiers as understood by the app. On macOS, native modifiers: ⌘ is ⌘.
pub fn app_mods(mods: ModifiersState) -> ModifiersState {
    mods
}

/// Formats a shortcut ("⇧⌘T") for keycap rendering (`Ctx::keys`): unchanged on macOS.
#[inline(always)]
pub fn key_caps(keys: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(keys)
}

/// Formats a shortcut ("⇧⌘T") as text: unchanged on macOS.
#[inline(always)]
pub fn key_label(keys: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(keys)
}

/// Executable path registered in agents (MCP server) when running as the installed app: inside a
/// `.app` bundle, excluding development builds under `target/`.
pub fn installed_exe() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    installed_in(&exe).then_some(exe)
}

/// Whether `exe` lives inside a `.app` at a persistent location. A newly downloaded app opened
/// without moving it runs from a read-only App Translocation copy that vanishes on exit, leaving
/// agents pointing at a missing server. Once moved to Applications, it gets registered.
fn installed_in(exe: &std::path::Path) -> bool {
    exe.to_str().is_some_and(|p| p.contains(".app/Contents/MacOS/")) && !super::translocated(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lasting_path_is_registered_in_the_agents() {
        let yes =
            ["/Applications/Midterm.app/Contents/MacOS/midterm", "/Volumes/Disco/Midterm.app/Contents/MacOS/midterm"];
        let no = [
            "/Users/a/midterm/target/debug/midterm",
            "/private/var/folders/x/T/AppTranslocation/1F2E-3D/d/Midterm.app/Contents/MacOS/midterm",
        ];
        assert!(yes.iter().all(|p| installed_in(std::path::Path::new(p))));
        assert!(!no.iter().any(|p| installed_in(std::path::Path::new(p))));
    }
}
