use winit::keyboard::ModifiersState;

/// Modifiers as understood by the app, which is designed around macOS shortcuts. On Linux and
/// Windows ⌘ is the Super (Windows) key, but the desktop intercepts many Super combinations and
/// on WSL it belongs to Windows: Ctrl+Shift stands in for ⌘ (as in other Linux terminals) and
/// Ctrl+Shift+Alt for ⌘⇧. Applies to mouse clicks too: Ctrl+Shift+click opens a link, as in kitty.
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

/// Converts a macOS-style shortcut ("⇧⌘T", modifiers in any order) to Linux/Windows modifiers
/// (see `app_mods` and `menu/desktop.rs`) and the remaining key. ⌃⌘F (fullscreen) becomes F11.
fn desktop_keys(keys: &str) -> Option<(Vec<&'static str>, &str)> {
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
        (false, ..) => {
            [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect()
        },
    };
    Some((names, rest))
}

/// Formats a shortcut ("⇧⌘T") for keycap rendering (`Ctx::keys`) with desktop modifiers:
/// "ctrl ⇧ alt T" (lowercase words render as named keycaps).
pub fn key_caps(keys: &str) -> std::borrow::Cow<'_, str> {
    let Some((names, rest)) = desktop_keys(keys) else { return keys.into() };
    let mut out: Vec<&str> = names
        .iter()
        .map(|n| {
            if *n == "Shift" {
                "⇧"
            } else if *n == "Ctrl" {
                "ctrl"
            } else {
                "alt"
            }
        })
        .collect();
    out.push(rest);
    out.join(" ").into()
}

/// Formats a shortcut ("⇧⌘T") as text with desktop modifiers: "Ctrl+Shift+Alt+T".
pub fn key_label(keys: &str) -> std::borrow::Cow<'_, str> {
    let Some((mut names, rest)) = desktop_keys(keys) else { return keys.into() };
    names.push(rest);
    names.join("+").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_shortcuts() {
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
    fn ctrl_shift_is_cmd() {
        let m = |s: &[ModifiersState]| s.iter().fold(ModifiersState::empty(), |a, b| a | *b);
        use ModifiersState as M;
        assert_eq!(app_mods(m(&[M::CONTROL, M::SHIFT])), M::SUPER);
        assert_eq!(app_mods(m(&[M::CONTROL, M::SHIFT, M::ALT])), M::SUPER | M::SHIFT);
        assert_eq!(app_mods(M::CONTROL), M::CONTROL);
        assert_eq!(app_mods(m(&[M::CONTROL, M::ALT])), m(&[M::CONTROL, M::ALT]));
        assert_eq!(app_mods(m(&[M::SUPER, M::SHIFT])), m(&[M::SUPER, M::SHIFT]));
    }
}
