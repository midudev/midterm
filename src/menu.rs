//! Barra de menús principal de macOS (Midterm, File, Edit, View, Shell, Window, Help) y panel
//! «Acerca de». Se construye con los textos de `i18n` y se reconstruye en vivo al cambiar idioma.

use winit::event_loop::EventLoopProxy;

use crate::i18n::{t, S};
use crate::pane::UserEvent;

pub const REPO_URL: &str = "https://github.com/midudev/midterm";
pub const MANUAL_URL: &str = "https://github.com/midudev/midterm/blob/main/docs/manual.md";
pub const ISSUES_URL: &str = "https://github.com/midudev/midterm/issues";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(isize)]
pub enum MenuAction {
    // App
    About = 1,
    Preferences,
    OpenConfig,
    ReloadConfig,
    Quit,

    // File
    NewSpace,
    NewSession,
    NewTab,
    NewWindow,
    SplitRight,
    SplitDown,
    ClosePane,
    CloseTab,
    CloseWindow,

    // Edit
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    FindNext,
    FindPrev,
    SearchAgents,
    Clear,

    // View
    Palette,
    Agents,
    Changes,
    Ports,
    Procs,
    Stats,
    Remote,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleTheme,
    ToggleStream,
    ToggleStreamKeys,
    ToggleFullscreen,

    // Shell
    JumpAgent,
    QueuePrompt,
    PrevBlock,
    NextBlock,
    CopyLastOutput,
    CopyLastCommand,
    RerunLast,
    EqualizePanes,
    MaximizePane,
    FloatPane,

    // Window
    NextTab,
    PrevTab,
    MoveTabToWindow,
    NextPane,

    // Help
    OpenManual,
    ReportIssue,
    OpenGitHub,
}

impl MenuAction {
    fn from_id(id: isize) -> Option<Self> {
        use MenuAction::*;
        const ALL: &[MenuAction] = &[
            About,
            Preferences,
            OpenConfig,
            ReloadConfig,
            Quit,
            NewSpace,
            NewSession,
            NewTab,
            NewWindow,
            SplitRight,
            SplitDown,
            ClosePane,
            CloseTab,
            CloseWindow,
            Undo,
            Redo,
            Cut,
            Copy,
            Paste,
            SelectAll,
            Find,
            FindNext,
            FindPrev,
            SearchAgents,
            Clear,
            Palette,
            Agents,
            Changes,
            Ports,
            Procs,
            Stats,
            Remote,
            ZoomIn,
            ZoomOut,
            ZoomReset,
            ToggleTheme,
            ToggleStream,
            ToggleStreamKeys,
            ToggleFullscreen,
            JumpAgent,
            QueuePrompt,
            PrevBlock,
            NextBlock,
            CopyLastOutput,
            CopyLastCommand,
            RerunLast,
            EqualizePanes,
            MaximizePane,
            FloatPane,
            NextTab,
            PrevTab,
            MoveTabToWindow,
            NextPane,
            OpenManual,
            ReportIssue,
            OpenGitHub,
        ];
        ALL.iter().copied().find(|a| *a as isize == id)
    }
}

/// Instala la barra de menús y conecta sus acciones con el bucle de eventos de winit.
#[cfg(target_os = "macos")]
pub fn install(proxy: EventLoopProxy<UserEvent>) {
    let menus = build_specs();
    ffi::menu::install(
        &menus,
        Some(Box::new(move |id| {
            if let Some(action) = MenuAction::from_id(id) {
                let _ = proxy.send_event(UserEvent::Menu(action));
            }
        })),
    );
}

#[cfg(not(target_os = "macos"))]
pub fn install(_proxy: EventLoopProxy<UserEvent>) {}

/// Reconstruye la barra de menús con el idioma actual (por ejemplo, al cambiar `language`).
#[cfg(target_os = "macos")]
pub fn rebuild() {
    let menus = build_specs();
    ffi::menu::install(&menus, None);
}

#[cfg(not(target_os = "macos"))]
pub fn rebuild() {}

/// Muestra el panel nativo «Acerca de Midterm».
#[cfg(target_os = "macos")]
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

#[cfg(not(target_os = "macos"))]
pub fn show_about() {}

#[cfg(target_os = "macos")]
fn build_specs() -> Vec<ffi::menu::MenuSpec> {
    use ffi::menu::{Entry, MenuSpec, Modifiers, ResponderKind, Role, Target};

    const NONE: Modifiers = Modifiers { cmd: false, shift: false, alt: false, ctrl: false };
    const CMD: Modifiers = Modifiers { cmd: true, shift: false, alt: false, ctrl: false };
    const CMD_SHIFT: Modifiers = Modifiers { cmd: true, shift: true, alt: false, ctrl: false };
    const CMD_ALT: Modifiers = Modifiers { cmd: true, shift: false, alt: true, ctrl: false };
    const CMD_CTRL: Modifiers = Modifiers { cmd: true, shift: false, alt: false, ctrl: true };
    const CTRL: Modifiers = Modifiers { cmd: false, shift: false, alt: false, ctrl: true };
    const CTRL_SHIFT: Modifiers = Modifiers { cmd: false, shift: true, alt: false, ctrl: true };

    let act = |title: S, key: &str, mods: Modifiers, a: MenuAction| Entry::Item {
        title: t(title).into(),
        key: key.into(),
        mods,
        target: Target::Action(a as isize),
    };
    let std_item = |title: S, key: &str, mods: Modifiers, selector: &'static str| Entry::Item {
        title: t(title).into(),
        key: key.into(),
        mods,
        target: Target::Standard(selector),
    };
    let resp = |title: S, key: &str, mods: Modifiers, kind: ResponderKind, a: MenuAction| Entry::Item {
        title: t(title).into(),
        key: key.into(),
        mods,
        target: Target::ResponderOr { kind, fallback_id: a as isize },
    };

    // Constantes Unicode de AppKit para flechas en keyEquivalent (NSUpArrowFunctionKey / NSDownArrowFunctionKey).
    const UP: &str = "\u{F700}";
    const DOWN: &str = "\u{F701}";

    vec![
        // 1. Midterm (App menu)
        MenuSpec {
            title: "Midterm".into(),
            role: Role::Normal,
            items: vec![
                act(S::MenuAbout, "", NONE, MenuAction::About),
                Entry::Separator,
                act(S::MenuPreferences, ",", CMD, MenuAction::Preferences),
                act(S::MenuOpenConfig, ",", CMD_ALT, MenuAction::OpenConfig),
                act(S::MenuReloadConfig, "", NONE, MenuAction::ReloadConfig),
                Entry::Separator,
                act(S::MenuRemote, "", NONE, MenuAction::Remote),
                Entry::Separator,
                Entry::Submenu(MenuSpec { title: t(S::MenuServices).into(), role: Role::Services, items: vec![] }),
                Entry::Separator,
                std_item(S::MenuHide, "h", CMD, "hide:"),
                std_item(S::MenuHideOthers, "h", CMD_ALT, "hideOtherApplications:"),
                std_item(S::MenuShowAll, "", NONE, "unhideAllApplications:"),
                Entry::Separator,
                act(S::MenuQuit, "q", CMD, MenuAction::Quit),
            ],
        },
        // 2. File
        MenuSpec {
            title: t(S::MenuFile).into(),
            role: Role::Normal,
            items: vec![
                act(S::MenuNewSpace, "t", CMD, MenuAction::NewSpace),
                act(S::MenuNewSession, "t", CMD_SHIFT, MenuAction::NewSession),
                act(S::MenuNewTab, "d", CMD, MenuAction::NewTab),
                act(S::MenuNewWindow, "n", CMD, MenuAction::NewWindow),
                Entry::Separator,
                act(S::MenuSplitRight, "d", CMD_ALT, MenuAction::SplitRight),
                act(S::MenuSplitDown, "d", CMD_SHIFT, MenuAction::SplitDown),
                Entry::Separator,
                act(S::MenuClosePane, "w", CMD, MenuAction::ClosePane),
                act(S::MenuCloseTab, "w", CMD_SHIFT, MenuAction::CloseTab),
                act(S::MenuCloseWindow, "w", CMD_ALT, MenuAction::CloseWindow),
            ],
        },
        // 3. Edit
        MenuSpec {
            title: t(S::MenuEdit).into(),
            role: Role::Normal,
            items: vec![
                resp(S::MenuUndo, "z", CMD, ResponderKind::Undo, MenuAction::Undo),
                resp(S::MenuRedo, "z", CMD_SHIFT, ResponderKind::Redo, MenuAction::Redo),
                Entry::Separator,
                resp(S::MenuCut, "x", CMD, ResponderKind::Cut, MenuAction::Cut),
                resp(S::MenuCopy, "c", CMD, ResponderKind::Copy, MenuAction::Copy),
                resp(S::MenuPaste, "v", CMD, ResponderKind::Paste, MenuAction::Paste),
                resp(S::MenuSelectAll, "a", CMD, ResponderKind::SelectAll, MenuAction::SelectAll),
                Entry::Separator,
                act(S::MenuFind, "f", CMD, MenuAction::Find),
                act(S::MenuFindNext, "g", CMD, MenuAction::FindNext),
                act(S::MenuFindPrev, "g", CMD_SHIFT, MenuAction::FindPrev),
                act(S::MenuSearchAgents, "f", CMD_SHIFT, MenuAction::SearchAgents),
                Entry::Separator,
                act(S::MenuClear, "k", CMD, MenuAction::Clear),
            ],
        },
        // 4. View
        MenuSpec {
            title: t(S::MenuView).into(),
            role: Role::Normal,
            items: vec![
                act(S::MenuPalette, "p", CMD, MenuAction::Palette),
                Entry::Separator,
                act(S::MenuAgents, "a", CMD_SHIFT, MenuAction::Agents),
                act(S::MenuChanges, "e", CMD, MenuAction::Changes),
                act(S::MenuPorts, "l", CMD_SHIFT, MenuAction::Ports),
                act(S::MenuProcs, "m", CMD_SHIFT, MenuAction::Procs),
                act(S::MenuStats, "u", CMD_SHIFT, MenuAction::Stats),
                Entry::Separator,
                act(S::MenuZoomIn, "+", CMD, MenuAction::ZoomIn),
                act(S::MenuZoomOut, "-", CMD, MenuAction::ZoomOut),
                act(S::MenuZoomReset, "0", CMD, MenuAction::ZoomReset),
                Entry::Separator,
                act(S::MenuToggleTheme, "", NONE, MenuAction::ToggleTheme),
                act(S::MenuToggleStream, "", NONE, MenuAction::ToggleStream),
                act(S::MenuToggleStreamKeys, "", NONE, MenuAction::ToggleStreamKeys),
                Entry::Separator,
                act(S::MenuFullscreen, "f", CMD_CTRL, MenuAction::ToggleFullscreen),
            ],
        },
        // 5. Shell
        MenuSpec {
            title: t(S::MenuShell).into(),
            role: Role::Normal,
            items: vec![
                act(S::MenuJumpAgent, "j", CMD, MenuAction::JumpAgent),
                act(S::MenuQueuePrompt, "q", CMD_SHIFT, MenuAction::QueuePrompt),
                Entry::Separator,
                act(S::MenuPrevBlock, UP, CMD, MenuAction::PrevBlock),
                act(S::MenuNextBlock, DOWN, CMD, MenuAction::NextBlock),
                act(S::MenuCopyLastOutput, "o", CMD_SHIFT, MenuAction::CopyLastOutput),
                act(S::MenuCopyLastCommand, "c", CMD_SHIFT, MenuAction::CopyLastCommand),
                act(S::MenuRerunLast, "", NONE, MenuAction::RerunLast),
                Entry::Separator,
                act(S::MenuEqualizePanes, "0", CMD_CTRL, MenuAction::EqualizePanes),
                act(S::MenuMaximizePane, "\r", CMD_SHIFT, MenuAction::MaximizePane),
                act(S::MenuFloatPane, "f", CMD_ALT, MenuAction::FloatPane),
            ],
        },
        // 6. Window
        MenuSpec {
            title: t(S::MenuWindow).into(),
            role: Role::Window,
            items: vec![
                std_item(S::MenuMinimize, "m", CMD, "performMiniaturize:"),
                std_item(S::MenuZoom, "", NONE, "performZoom:"),
                Entry::Separator,
                act(S::MenuNextTab, "\t", CTRL, MenuAction::NextTab),
                act(S::MenuPrevTab, "\t", CTRL_SHIFT, MenuAction::PrevTab),
                act(S::MenuMoveTabToWindow, "", NONE, MenuAction::MoveTabToWindow),
                Entry::Separator,
                act(S::MenuNextPane, "]", CMD, MenuAction::NextPane),
                Entry::Separator,
                std_item(S::MenuBringAllToFront, "", NONE, "arrangeInFront:"),
            ],
        },
        // 7. Help
        MenuSpec {
            title: t(S::MenuHelp).into(),
            role: Role::Help,
            items: vec![
                act(S::MenuManual, "", NONE, MenuAction::OpenManual),
                act(S::MenuReportIssue, "", NONE, MenuAction::ReportIssue),
                Entry::Separator,
                act(S::MenuGitHub, "", NONE, MenuAction::OpenGitHub),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_action_roundtrip() {
        assert_eq!(MenuAction::from_id(MenuAction::About as isize), Some(MenuAction::About));
        assert_eq!(MenuAction::from_id(MenuAction::OpenGitHub as isize), Some(MenuAction::OpenGitHub));
        assert_eq!(MenuAction::from_id(0), None);
        assert_eq!(MenuAction::from_id(9999), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn specs_have_standard_top_level_menus_and_roles() {
        use ffi::menu::Role;
        let specs = build_specs();
        assert_eq!(specs.len(), 7);
        assert_eq!(specs[0].title, "Midterm");
        assert!(specs.iter().any(|m| m.role == Role::Window));
        assert!(specs.iter().any(|m| m.role == Role::Help));
    }
}
