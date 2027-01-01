//! Linux y Windows: no hay una barra de menús común (GNOME no la tiene y cada escritorio la pone a su
//! manera), así que de los menús quedan sus atajos de teclado, con Ctrl+Mayús donde macOS lleva
//! ⌘ (ver `os::app_mods`), y el resto está en la paleta de órdenes.
//!
//! | macOS | Linux                             |
//! |-------|-----------------------------------|
//! | ⌘     | Ctrl+Mayús (o Super)              |
//! | ⌘⇧    | Ctrl+Mayús+Alt                    |
//! | ⌘⌥    | Ctrl+Alt                          |
//! | ⌘⌃    | Ctrl+Alt (pantalla completa: F11) |
//! | ⌃⇧    | Ctrl+Mayús                        |

use std::sync::OnceLock;

use winit::event::{ElementState, KeyEvent};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use super::{menus, MenuAction, Mods, Target, DOWN, REPO_URL, UP};
use crate::pane::UserEvent;

/// No hay barra de menús que instalar.
pub fn install(_proxy: EventLoopProxy<UserEvent>) {}

pub fn rebuild() {}

/// «Acerca de»: la página del proyecto, con la versión y el manual.
pub fn show_about() {
    platform::open(REPO_URL);
}

/// Los atajos de los menús, con los modificadores como los ve la app (`os::app_mods`).
fn table() -> &'static [(&'static str, ModifiersState, MenuAction)] {
    static TABLE: OnceLock<Vec<(&'static str, ModifiersState, MenuAction)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut all = Vec::new();
        for m in menus() {
            m.shortcuts(&mut all);
        }
        // ⌘⌃ cae en Ctrl+Alt, como ⌘⌥: si coinciden, gana ⌘⌥.
        crate::sort::by_key(&mut all, |(_, m, _)| m.cmd && m.ctrl);
        all.into_iter()
            .filter_map(|(key, mods, target)| {
                let action = match target {
                    Target::Action(a) | Target::Responder(_, a) => a,
                    Target::System(_) => return None,
                };
                // F11, como en las demás apps de Linux.
                (action != MenuAction::ToggleFullscreen).then(|| (key, linux_mods(mods), action))
            })
            .collect()
    })
}

fn linux_mods(m: Mods) -> ModifiersState {
    use ModifiersState as M;
    match (m.cmd, m.shift, m.alt, m.ctrl) {
        (true, true, ..) => M::SUPER | M::SHIFT,
        (true, false, true, _) | (true, false, _, true) => M::CONTROL | M::ALT,
        (true, ..) => M::SUPER,
        // Ctrl+Mayús es ⌘ para la app.
        (false, true, false, true) => M::SUPER,
        (false, shift, alt, ctrl) => {
            let mut out = M::empty();
            out.set(M::SHIFT, shift);
            out.set(M::ALT, alt);
            out.set(M::CONTROL, ctrl);
            out
        },
    }
}

/// La acción de los menús que dispara esta tecla con estos modificadores (los de la app, ver
/// `os::app_mods`), si hay una.
pub fn shortcut(event: &KeyEvent, mods: ModifiersState) -> Option<MenuAction> {
    if event.state != ElementState::Pressed {
        return None;
    }
    if event.logical_key == Key::Named(NamedKey::F11) && mods.is_empty() {
        return Some(MenuAction::ToggleFullscreen);
    }
    let find = |key: &str| table().iter().find(|(k, m, _)| *k == key && *m == mods).map(|(.., a)| *a);
    let found = key_name(&event.key_without_modifiers()).and_then(|k| find(&k));
    // Con otra distribución (cirílico, griego…), la letra de la tecla en una QWERTY.
    found.or_else(|| physical_name(event.physical_key).and_then(find))
}

/// La tecla como en la tabla: el carácter en minúscula, o `UP`, `DOWN`, `"\t"`, `"\r"`.
fn key_name(key: &Key) -> Option<String> {
    Some(match key {
        Key::Character(s) => match s.as_str() {
            // ⌘+ suele ser ⌘= sin la Mayús (inglés).
            "=" => "+".to_string(),
            s => s.to_lowercase(),
        },
        Key::Named(NamedKey::ArrowUp) => UP.to_string(),
        Key::Named(NamedKey::ArrowDown) => DOWN.to_string(),
        Key::Named(NamedKey::Tab) => "\t".to_string(),
        Key::Named(NamedKey::Enter) => "\r".to_string(),
        _ => return None,
    })
}

fn physical_name(key: PhysicalKey) -> Option<&'static str> {
    let PhysicalKey::Code(code) = key else { return None };
    use KeyCode::*;
    Some(match code {
        KeyA => "a",
        KeyC => "c",
        KeyD => "d",
        KeyE => "e",
        KeyF => "f",
        KeyG => "g",
        KeyJ => "j",
        KeyK => "k",
        KeyL => "l",
        KeyM => "m",
        KeyN => "n",
        KeyO => "o",
        KeyP => "p",
        KeyQ => "q",
        KeyT => "t",
        KeyU => "u",
        KeyV => "v",
        KeyW => "w",
        KeyX => "x",
        KeyZ => "z",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModifiersState as M;

    fn find(key: &str, mods: ModifiersState) -> Option<MenuAction> {
        table().iter().find(|(k, m, _)| *k == key && *m == mods).map(|(.., a)| *a)
    }

    #[test]
    fn cmd_is_ctrl_shift() {
        assert_eq!(find("t", M::SUPER), Some(MenuAction::NewSpace));
        assert_eq!(find("c", M::SUPER), Some(MenuAction::Copy));
        assert_eq!(find("v", M::SUPER), Some(MenuAction::Paste));
        assert_eq!(find("t", M::SUPER | M::SHIFT), Some(MenuAction::NewSession));
        assert_eq!(find("d", M::CONTROL | M::ALT), Some(MenuAction::SplitRight));
        // ⌘⌥F (flotar) y ⌘⌃F (pantalla completa, que es F11) caen en Ctrl+Alt+F.
        assert_eq!(find("f", M::CONTROL | M::ALT), Some(MenuAction::FloatPane));
        assert_eq!(find("0", M::CONTROL | M::ALT), Some(MenuAction::EqualizePanes));
        // ⌃Tab y ⌃⇧Tab (Ctrl+Mayús es ⌘).
        assert_eq!(find("\t", M::CONTROL), Some(MenuAction::NextTab));
        assert_eq!(find("\t", M::SUPER), Some(MenuAction::PrevTab));
        // Lo que es solo de macOS (ocultar, minimizar) no está.
        assert_eq!(find("h", M::SUPER), None);
        assert_eq!(find("m", M::SUPER), None);
        // Ctrl solo sigue siendo del terminal.
        assert_eq!(find("c", M::CONTROL), None);
    }

    #[test]
    fn keys_by_name() {
        assert_eq!(key_name(&Key::Character("T".into())).as_deref(), Some("t"));
        assert_eq!(key_name(&Key::Character("=".into())).as_deref(), Some("+"));
        assert_eq!(key_name(&Key::Named(NamedKey::ArrowUp)).as_deref(), Some(UP));
        assert_eq!(physical_name(PhysicalKey::Code(KeyCode::KeyT)), Some("t"));
    }
}
