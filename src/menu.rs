//! The app menus (Midterm, File, Edit, View, Shell, Window, Help) with their shortcuts, plus the
//! "About" panel. The list is the same across all systems (`menus`); each platform presents it in
//! its own way: macOS in the menu bar (`macos.rs`), rebuilt live on language changes; Linux,
//! which has no unified menu bar, via the same keyboard shortcuts (`linux.rs`) and the rest from
//! the command palette.

use crate::i18n::S;

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
pub use desktop::{install, rebuild, shortcut, show_about};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{install, rebuild, shortcut, show_about};

pub const REPO_URL: &str = "https://github.com/midudev/midterm";
pub const ISSUES_URL: &str = "https://github.com/midudev/midterm/issues";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(isize)]
pub enum MenuAction {
    // App
    About = 1,
    CheckForUpdates,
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
    Files,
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
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn from_id(id: isize) -> Option<Self> {
        use MenuAction::*;
        const ALL: &[MenuAction] = &[
            About,
            CheckForUpdates,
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
            Files,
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

/// Shortcut modifiers as written on macOS (⌘ ⇧ ⌥ ⌃). Linux translates them (see `linux.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

const NONE: Mods = Mods { cmd: false, shift: false, alt: false, ctrl: false };
const CMD: Mods = Mods { cmd: true, shift: false, alt: false, ctrl: false };
const CMD_SHIFT: Mods = Mods { cmd: true, shift: true, alt: false, ctrl: false };
const CMD_ALT: Mods = Mods { cmd: true, shift: false, alt: true, ctrl: false };
const CMD_CTRL: Mods = Mods { cmd: true, shift: false, alt: false, ctrl: true };
const CTRL: Mods = Mods { cmd: false, shift: false, alt: false, ctrl: true };
const CTRL_SHIFT: Mods = Mods { cmd: false, shift: true, alt: false, ctrl: true };

/// Shortcut keys that are not regular characters: the arrow keys. Other keys are written literally
/// (`"t"`, `"\t"`, `"\r"`).
pub const UP: &str = "↑";
pub const DOWN: &str = "↓";

/// Standard system command executed when a text field has focus (the embedded browser, a dialog)
/// before midterm's own action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Responder {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// What a menu entry triggers when clicked or invoked via its shortcut.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Target {
    Action(MenuAction),
    /// A window or app command handled by the OS on macOS (`hide:`, `performMiniaturize:`…).
    /// Not applicable on Linux.
    System(&'static str),
    /// Dispatches to the focused text field if there is one (see `Responder`); otherwise midterm's
    /// action.
    Responder(Responder, MenuAction),
}

/// Menu title: either the app name or a localized string.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Title {
    App,
    Text(S),
}

/// Menus populated automatically by the system (Services, window list, Help search).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Role {
    Normal,
    Services,
    Window,
    Help,
}

#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Entry {
    Item { title: S, key: &'static str, mods: Mods, target: Target },
    Separator,
    Submenu(Menu),
}

#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Menu {
    pub title: Title,
    pub role: Role,
    pub items: Vec<Entry>,
}

impl Menu {
    /// Entries with shortcuts, including those in submenus: (key, modifiers, target).
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    fn shortcuts(&self, out: &mut Vec<(&'static str, Mods, Target)>) {
        for e in &self.items {
            match e {
                Entry::Item { key, mods, target, .. } if !key.is_empty() => out.push((key, *mods, *target)),
                Entry::Submenu(m) => m.shortcuts(out),
                _ => {},
            }
        }
    }
}

/// All menus, in order.
fn menus() -> Vec<Menu> {
    let act = |title: S, key: &'static str, mods: Mods, a: MenuAction| Entry::Item {
        title,
        key,
        mods,
        target: Target::Action(a),
    };
    let sys = |title: S, key: &'static str, mods: Mods, selector: &'static str| Entry::Item {
        title,
        key,
        mods,
        target: Target::System(selector),
    };
    let resp = |title: S, key: &'static str, mods: Mods, r: Responder, a: MenuAction| Entry::Item {
        title,
        key,
        mods,
        target: Target::Responder(r, a),
    };

    vec![
        // 1. Midterm (App menu)
        Menu {
            title: Title::App,
            role: Role::Normal,
            items: vec![
                act(S::MenuAbout, "", NONE, MenuAction::About),
                act(S::MenuCheckUpdates, "", NONE, MenuAction::CheckForUpdates),
                Entry::Separator,
                act(S::MenuPreferences, ",", CMD, MenuAction::Preferences),
                act(S::MenuOpenConfig, ",", CMD_ALT, MenuAction::OpenConfig),
                act(S::MenuReloadConfig, "", NONE, MenuAction::ReloadConfig),
                Entry::Separator,
                act(S::MenuRemote, "", NONE, MenuAction::Remote),
                Entry::Separator,
                Entry::Submenu(Menu { title: Title::Text(S::MenuServices), role: Role::Services, items: vec![] }),
                Entry::Separator,
                sys(S::MenuHide, "h", CMD, "hide:"),
                sys(S::MenuHideOthers, "h", CMD_ALT, "hideOtherApplications:"),
                sys(S::MenuShowAll, "", NONE, "unhideAllApplications:"),
                Entry::Separator,
                act(S::MenuQuit, "q", CMD, MenuAction::Quit),
            ],
        },
        // 2. File
        Menu {
            title: Title::Text(S::MenuFile),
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
        Menu {
            title: Title::Text(S::MenuEdit),
            role: Role::Normal,
            items: vec![
                resp(S::MenuUndo, "z", CMD, Responder::Undo, MenuAction::Undo),
                resp(S::MenuRedo, "z", CMD_SHIFT, Responder::Redo, MenuAction::Redo),
                Entry::Separator,
                resp(S::MenuCut, "x", CMD, Responder::Cut, MenuAction::Cut),
                resp(S::MenuCopy, "c", CMD, Responder::Copy, MenuAction::Copy),
                resp(S::MenuPaste, "v", CMD, Responder::Paste, MenuAction::Paste),
                resp(S::MenuSelectAll, "a", CMD, Responder::SelectAll, MenuAction::SelectAll),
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
        Menu {
            title: Title::Text(S::MenuView),
            role: Role::Normal,
            items: vec![
                act(S::MenuPalette, "p", CMD, MenuAction::Palette),
                Entry::Separator,
                act(S::MenuAgents, "a", CMD_SHIFT, MenuAction::Agents),
                act(S::MenuChanges, "e", CMD, MenuAction::Changes),
                act(S::MenuFiles, "e", CMD_SHIFT, MenuAction::Files),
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
        Menu {
            title: Title::Text(S::MenuShell),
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
        Menu {
            title: Title::Text(S::MenuWindow),
            role: Role::Window,
            items: vec![
                sys(S::MenuMinimize, "m", CMD, "performMiniaturize:"),
                sys(S::MenuZoom, "", NONE, "performZoom:"),
                Entry::Separator,
                act(S::MenuNextTab, "\t", CTRL, MenuAction::NextTab),
                act(S::MenuPrevTab, "\t", CTRL_SHIFT, MenuAction::PrevTab),
                act(S::MenuMoveTabToWindow, "", NONE, MenuAction::MoveTabToWindow),
                Entry::Separator,
                act(S::MenuNextPane, "]", CMD, MenuAction::NextPane),
                Entry::Separator,
                sys(S::MenuBringAllToFront, "", NONE, "arrangeInFront:"),
            ],
        },
        // 7. Help
        Menu {
            title: Title::Text(S::MenuHelp),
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

    #[test]
    fn standard_top_level_menus_and_roles() {
        let menus = menus();
        assert_eq!(menus.len(), 7);
        assert!(matches!(menus[0].title, Title::App));
        assert!(menus.iter().any(|m| m.role == Role::Window));
        assert!(menus.iter().any(|m| m.role == Role::Help));
    }

    /// Each shortcut maps to a single action.
    #[test]
    fn shortcuts_are_unique() {
        let mut all = Vec::new();
        for m in menus() {
            m.shortcuts(&mut all);
        }
        for (i, (key, mods, _)) in all.iter().enumerate() {
            assert!(!all[..i].iter().any(|(k, m, _)| k == key && m == mods), "{key:?} {mods:?}");
        }
    }
}
