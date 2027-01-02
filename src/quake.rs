//! Global Quake / Dropdown mode (`quake_mode = true`, `quake_hotkey = "ctrl+`"`):
//! registers a system-wide shortcut that drops Midterm down across the top of the screen
//! from any app, and hides it when pressed again. macOS only.

use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::keybindings::{parse_chord, KeyId};
use crate::pane::UserEvent;

#[cfg(target_os = "macos")]
pub struct HotkeyHandle(#[allow(dead_code)] ffi::appkit::GlobalHotKey);

#[cfg(not(target_os = "macos"))]
pub struct HotkeyHandle;

/// Registers the global dropdown hotkey according to `spec` (e.g. `"ctrl+`"` or `"alt+space"`).
pub fn register(spec: &str, proxy: EventLoopProxy<UserEvent>) -> Option<HotkeyHandle> {
    #[cfg(target_os = "macos")]
    {
        let (keycode, mods) = macos_hotkey(spec)?;
        let handle = ffi::appkit::GlobalHotKey::register(keycode, mods, move || {
            let _ = proxy.send_event(UserEvent::QuakeToggle);
        })?;
        Some(HotkeyHandle(handle))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (spec, proxy);
        None
    }
}

/// Toggles dropdown visibility and pins the window flush to the top of the active monitor.
pub fn toggle_window(window: &Window, height_frac: f32) {
    #[cfg(target_os = "macos")]
    {
        if let Some(ns_window) = ffi::appkit::view(window).and_then(|v| v.window()) {
            ffi::appkit::toggle_quake_window(&ns_window, height_frac);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, height_frac);
}

/// Translates a shortcut string into macOS Carbon `(virtual_keycode, modifier_mask)`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_hotkey(spec: &str) -> Option<(u32, u32)> {
    use winit::keyboard::NamedKey;
    let chord = parse_chord(spec)?;
    let mut mods: u32 = 0;
    if chord.cmd {
        mods |= 256; // cmdKey
    }
    if chord.shift {
        mods |= 512; // shiftKey
    }
    if chord.alt {
        mods |= 2048; // optionKey
    }
    if chord.ctrl {
        mods |= 4096; // controlKey
    }
    let keycode: u32 = match &chord.key {
        KeyId::Named(NamedKey::Space) => 49,
        KeyId::Named(NamedKey::Enter) => 36,
        KeyId::Named(NamedKey::Tab) => 48,
        KeyId::Named(NamedKey::Escape) => 53,
        KeyId::Named(NamedKey::F1) => 122,
        KeyId::Named(NamedKey::F2) => 120,
        KeyId::Named(NamedKey::F3) => 99,
        KeyId::Named(NamedKey::F4) => 118,
        KeyId::Named(NamedKey::F5) => 96,
        KeyId::Named(NamedKey::F6) => 97,
        KeyId::Named(NamedKey::F7) => 98,
        KeyId::Named(NamedKey::F8) => 100,
        KeyId::Named(NamedKey::F9) => 101,
        KeyId::Named(NamedKey::F10) => 109,
        KeyId::Named(NamedKey::F11) => 103,
        KeyId::Named(NamedKey::F12) => 111,
        KeyId::Char(s) => match s.as_str() {
            "`" | "~" => 50,
            "a" => 0,
            "s" => 1,
            "d" => 2,
            "f" => 3,
            "h" => 4,
            "g" => 5,
            "z" => 6,
            "x" => 7,
            "c" => 8,
            "v" => 9,
            "b" => 11,
            "q" => 12,
            "w" => 13,
            "e" => 14,
            "r" => 15,
            "y" => 16,
            "t" => 17,
            "1" => 18,
            "2" => 19,
            "3" => 20,
            "4" => 21,
            "6" => 22,
            "5" => 23,
            "=" => 24,
            "9" => 25,
            "7" => 26,
            "-" => 27,
            "8" => 28,
            "0" => 29,
            "]" => 30,
            "o" => 31,
            "u" => 32,
            "[" => 33,
            "i" => 34,
            "p" => 35,
            "l" => 37,
            "j" => 38,
            "'" => 39,
            "k" => 40,
            ";" => 41,
            "\\" => 42,
            "," => 43,
            "/" => 44,
            "n" => 45,
            "m" => 46,
            "." => 47,
            _ => return None,
        },
        _ => return None,
    };
    Some((keycode, mods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quake_hotkeys() {
        assert_eq!(macos_hotkey("ctrl+`"), Some((50, 4096)));
        assert_eq!(macos_hotkey("alt+space"), Some((49, 2048)));
        assert_eq!(macos_hotkey("cmd+shift+t"), Some((17, 256 | 512)));
    }
}
