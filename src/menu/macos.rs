//! macOS: la barra de menús de AppKit (con los menús del sistema: Servicios, la lista de
//! ventanas) y su panel «Acerca de».

use winit::event_loop::EventLoopProxy;

use super::{menus, Entry, Menu, MenuAction, Mods, Responder, Role, Target, Title, DOWN, ISSUES_URL, MANUAL_URL, REPO_URL, UP};
use crate::i18n::{t, S};
use crate::pane::UserEvent;

/// Instala la barra de menús y conecta sus acciones con el bucle de eventos de winit.
pub fn install(proxy: EventLoopProxy<UserEvent>) {
    ffi::menu::install(
        &specs(),
        Some(Box::new(move |id| {
            if let Some(action) = MenuAction::from_id(id) {
                let _ = proxy.send_event(UserEvent::Menu(action));
            }
        })),
    );
}

/// Reconstruye la barra de menús con el idioma actual (por ejemplo, al cambiar `language`).
pub fn rebuild() {
    ffi::menu::install(&specs(), None);
}

/// Los atajos los atiende la barra de menús antes de que la tecla llegue a la ventana.
#[inline(always)]
pub fn shortcut(_event: &winit::event::KeyEvent, _mods: winit::keyboard::ModifiersState) -> Option<MenuAction> {
    None
}

/// Muestra el panel nativo «Acerca de Midterm».
pub fn show_about() {
    let build = option_env!("MIDTERM_BUILD").unwrap_or("1");
    let info = ffi::menu::AboutInfo {
        name: "Midterm",
        version: env!("CARGO_PKG_VERSION"),
        build,
        tagline: t(S::AboutTagline),
        links: &[("GitHub", REPO_URL), (t(S::AboutManual), MANUAL_URL), (t(S::AboutIssues), ISSUES_URL)],
        copyright: "© 2026 midudev",
    };
    ffi::menu::show_about(&info);
}

fn specs() -> Vec<ffi::menu::MenuSpec> {
    menus().iter().map(spec).collect()
}

fn spec(m: &Menu) -> ffi::menu::MenuSpec {
    use ffi::menu::{Entry as E, MenuSpec, ResponderKind, Role as R, Target as T};
    let items = m
        .items
        .iter()
        .map(|e| match e {
            Entry::Item { title, key, mods, target } => E::Item {
                title: t(*title).into(),
                key: key_equivalent(key).into(),
                mods: modifiers(*mods),
                target: match *target {
                    Target::Action(a) => T::Action(a as isize),
                    Target::System(selector) => T::Standard(selector),
                    Target::Responder(r, a) => T::ResponderOr {
                        kind: match r {
                            Responder::Undo => ResponderKind::Undo,
                            Responder::Redo => ResponderKind::Redo,
                            Responder::Cut => ResponderKind::Cut,
                            Responder::Copy => ResponderKind::Copy,
                            Responder::Paste => ResponderKind::Paste,
                            Responder::SelectAll => ResponderKind::SelectAll,
                        },
                        fallback_id: a as isize,
                    },
                },
            },
            Entry::Separator => E::Separator,
            Entry::Submenu(sub) => E::Submenu(spec(sub)),
        })
        .collect();
    MenuSpec {
        title: match m.title {
            Title::App => "Midterm".into(),
            Title::Text(s) => t(s).into(),
        },
        role: match m.role {
            Role::Normal => R::Normal,
            Role::Services => R::Services,
            Role::Window => R::Window,
            Role::Help => R::Help,
        },
        items,
    }
}

/// La tecla como la espera AppKit: las flechas son sus constantes Unicode (`NSUpArrowFunctionKey`,
/// `NSDownArrowFunctionKey`).
fn key_equivalent(key: &str) -> &str {
    match key {
        UP => "\u{F700}",
        DOWN => "\u{F701}",
        k => k,
    }
}

fn modifiers(m: Mods) -> ffi::menu::Modifiers {
    ffi::menu::Modifiers { cmd: m.cmd, shift: m.shift, alt: m.alt, ctrl: m.ctrl }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_have_the_app_menu_and_the_arrows() {
        let specs = specs();
        assert_eq!(specs[0].title, "Midterm");
        assert_eq!(key_equivalent(UP), "\u{F700}");
        assert_eq!(key_equivalent("t"), "t");
    }
}
