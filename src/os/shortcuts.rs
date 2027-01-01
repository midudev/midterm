use winit::keyboard::ModifiersState;

/// Los modificadores tal como los entiende la app, que piensa en los atajos de macOS. En Linux y Windows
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
/// Linux (ver `app_mods` y `menu/desktop.rs`), y la tecla que queda. ⌃⌘F, pantalla completa, es F11.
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

/// Un atajo («⇧⌘T») para dibujarlo en teclas (`Ctx::keys`), con los modificadores de Linux:
/// «ctrl ⇧ alt T» (las palabras en minúscula son una tecla con su nombre).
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

/// Un atajo («⇧⌘T») escrito como texto, con los modificadores de Linux: «Ctrl+Shift+Alt+T».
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
