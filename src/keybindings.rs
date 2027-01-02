//! Custom user keybindings configured via `[keybindings]` in `config.toml`.
//!
//! Example:
//! ```toml
//! [keybindings]
//! "cmd+shift+h" = "focus_left"
//! "ctrl+alt+b" = "toggle_broadcast"
//! "cmd+k" = "none"
//! ```

use std::collections::BTreeMap;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::layout::Dir;
use crate::palette::Action;

/// What a custom keybinding can trigger.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Binding {
    Action(Action),
    Focus(Dir),
    Resize(Dir),
    Copy,
    Paste,
    /// Explicitly disables any built-in binding for this chord.
    Unbind,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Chord {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: KeyId,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum KeyId {
    Char(String),
    Named(NamedKey),
}

/// Parses a shortcut string such as `"cmd+shift+d"`, `"ctrl+alt+left"`, or `"ctrl+`"`.
pub fn parse_chord(spec: &str) -> Option<Chord> {
    let mut cmd = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<KeyId> = None;

    // Support trailing `+` as the literal plus key (e.g. `"cmd++"` or `"cmd+plus"`).
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = if let Some(prefix) = trimmed.strip_suffix("++") {
        let mut v: Vec<&str> = prefix.split('+').filter(|s| !s.is_empty()).collect();
        v.push("+");
        v
    } else {
        trimmed.split('+').filter(|s| !s.is_empty()).collect()
    };

    for raw in parts {
        let tok = raw.trim().to_ascii_lowercase();
        match tok.as_str() {
            "cmd" | "super" | "meta" | "command" | "⌘" => cmd = true,
            "ctrl" | "control" | "⌃" => ctrl = true,
            "alt" | "opt" | "option" | "⌥" => alt = true,
            "shift" | "⇧" => shift = true,
            other => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_key(other)?);
            },
        }
    }

    Some(Chord { cmd, ctrl, alt, shift, key: key? })
}

fn parse_key(k: &str) -> Option<KeyId> {
    let named = match k {
        "enter" | "return" | "cr" => NamedKey::Enter,
        "tab" => NamedKey::Tab,
        "space" => NamedKey::Space,
        "esc" | "escape" => NamedKey::Escape,
        "backspace" | "bs" => NamedKey::Backspace,
        "delete" | "del" => NamedKey::Delete,
        "insert" | "ins" => NamedKey::Insert,
        "up" | "arrowup" => NamedKey::ArrowUp,
        "down" | "arrowdown" => NamedKey::ArrowDown,
        "left" | "arrowleft" => NamedKey::ArrowLeft,
        "right" | "arrowright" => NamedKey::ArrowRight,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" | "pgup" => NamedKey::PageUp,
        "pagedown" | "pgdn" => NamedKey::PageDown,
        "f1" => NamedKey::F1,
        "f2" => NamedKey::F2,
        "f3" => NamedKey::F3,
        "f4" => NamedKey::F4,
        "f5" => NamedKey::F5,
        "f6" => NamedKey::F6,
        "f7" => NamedKey::F7,
        "f8" => NamedKey::F8,
        "f9" => NamedKey::F9,
        "f10" => NamedKey::F10,
        "f11" => NamedKey::F11,
        "f12" => NamedKey::F12,
        "plus" => return Some(KeyId::Char("+".into())),
        "minus" => return Some(KeyId::Char("-".into())),
        "comma" => return Some(KeyId::Char(",".into())),
        "period" | "dot" => return Some(KeyId::Char(".".into())),
        "backtick" | "grave" => return Some(KeyId::Char("`".into())),
        _ => {
            if k.chars().count() == 1 {
                return Some(KeyId::Char(k.to_string()));
            }
            return None;
        },
    };
    Some(KeyId::Named(named))
}

/// Parses an action name from `[keybindings]` into a `Binding`.
pub fn parse_binding(name: &str) -> Option<Binding> {
    let norm = name.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    Some(match norm.as_str() {
        "none" | "unbind" | "disabled" => Binding::Unbind,
        "new_space" => Binding::Action(Action::NewSpace),
        "new_session" => Binding::Action(Action::NewSession),
        "new_tab" | "new_terminal" => Binding::Action(Action::NewTab),
        "new_window" => Binding::Action(Action::NewWindow),
        "move_tab_to_window" => Binding::Action(Action::MoveTabToWindow),
        "close_tab" | "close_space" => Binding::Action(Action::CloseTab),
        "close_pane" => Binding::Action(Action::ClosePane),
        "reopen_closed" => Binding::Action(Action::ReopenClosed),
        "split_right" => Binding::Action(Action::SplitRight),
        "split_down" => Binding::Action(Action::SplitDown),
        "next_tab" | "next_space" => Binding::Action(Action::NextTab),
        "prev_tab" | "prev_space" => Binding::Action(Action::PrevTab),
        "next_pane" => Binding::Action(Action::NextPane),
        "equalize_panes" => Binding::Action(Action::EqualizePanes),
        "maximize_pane" => Binding::Action(Action::MaximizePane),
        "float_pane" => Binding::Action(Action::FloatPane),
        "find" => Binding::Action(Action::Find),
        "search_agents" => Binding::Action(Action::SearchAgents),
        "search_content" | "search_in_files" => Binding::Action(Action::SearchInFiles),
        "clear" => Binding::Action(Action::Clear),
        "copy_last_output" => Binding::Action(Action::CopyLastOutput),
        "copy_last_command" => Binding::Action(Action::CopyLastCommand),
        "rerun_last" => Binding::Action(Action::RerunLast),
        "prev_block" => Binding::Action(Action::PrevBlock),
        "next_block" => Binding::Action(Action::NextBlock),
        "zoom_in" => Binding::Action(Action::ZoomIn),
        "zoom_out" => Binding::Action(Action::ZoomOut),
        "zoom_reset" => Binding::Action(Action::ZoomReset),
        "toggle_theme" => Binding::Action(Action::ToggleTheme),
        "toggle_stream" => Binding::Action(Action::ToggleStream),
        "toggle_stream_keys" => Binding::Action(Action::ToggleStreamKeys),
        "toggle_broadcast" => Binding::Action(Action::ToggleBroadcast),
        "toggle_ligatures" => Binding::Action(Action::ToggleLigatures),
        "toggle_quake" => Binding::Action(Action::ToggleQuake),
        "rename_space" => Binding::Action(Action::RenameSpace),
        "save_layout" => Binding::Action(Action::SaveLayout),
        "new_worktree" => Binding::Action(Action::NewWorktree),
        "export_output" => Binding::Action(Action::ExportOutput),
        "preferences" => Binding::Action(Action::Preferences),
        "check_updates" => Binding::Action(Action::CheckUpdates),
        "open_config" => Binding::Action(Action::OpenConfig),
        "reload_config" => Binding::Action(Action::ReloadConfig),
        "select_all" => Binding::Action(Action::SelectAll),
        "toggle_fullscreen" => Binding::Action(Action::ToggleFullscreen),
        "changes" | "git_diff" => Binding::Action(Action::Changes),
        "files" | "file_tree" => Binding::Action(Action::Files),
        "agents" => Binding::Action(Action::Agents),
        "ports" => Binding::Action(Action::Ports),
        "procs" | "processes" => Binding::Action(Action::Procs),
        "stats" | "usage" => Binding::Action(Action::Stats),
        "remote" => Binding::Action(Action::Remote),
        "revoke_remote" => Binding::Action(Action::RevokeRemote),
        "jump_agent" => Binding::Action(Action::JumpAgent),
        "queue_prompt" => Binding::Action(Action::QueuePrompt),
        "quit" => Binding::Action(Action::Quit),
        "focus_left" => Binding::Focus(Dir::Left),
        "focus_right" => Binding::Focus(Dir::Right),
        "focus_up" => Binding::Focus(Dir::Up),
        "focus_down" => Binding::Focus(Dir::Down),
        "resize_left" => Binding::Resize(Dir::Left),
        "resize_right" => Binding::Resize(Dir::Right),
        "resize_up" => Binding::Resize(Dir::Up),
        "resize_down" => Binding::Resize(Dir::Down),
        "copy" => Binding::Copy,
        "paste" => Binding::Paste,
        _ => return None,
    })
}

/// Resolves a key event against user-defined `[keybindings]`.
pub fn resolve(map: &BTreeMap<String, String>, ev: &KeyEvent, mods: ModifiersState) -> Option<Binding> {
    if map.is_empty() {
        return None;
    }
    let plain = ev.key_without_modifiers();
    let ev_key = match (&ev.logical_key, plain.as_ref()) {
        (Key::Named(n), _) => KeyId::Named(*n),
        (_, Key::Character(s)) => KeyId::Char(s.to_lowercase()),
        (Key::Character(s), _) => KeyId::Char(s.to_lowercase()),
        _ => return None,
    };
    let ev_chord = Chord {
        cmd: mods.super_key(),
        ctrl: mods.control_key(),
        alt: mods.alt_key(),
        shift: mods.shift_key(),
        key: ev_key,
    };
    for (spec, action) in map {
        if let Some(chord) = parse_chord(spec) {
            if chord == ev_chord {
                if let Some(b) = parse_binding(action) {
                    return Some(b);
                }
            }
        }
    }
    None
}

/// Formats a parsed chord for display in the command palette (e.g. `"⌘⇧H"` on macOS).
pub fn format_chord(c: &Chord) -> String {
    let mut out = String::new();
    if c.ctrl {
        out.push_str(if cfg!(target_os = "macos") { "⌃" } else { "Ctrl+" });
    }
    if c.alt {
        out.push_str(if cfg!(target_os = "macos") { "⌥" } else { "Alt+" });
    }
    if c.shift {
        out.push_str(if cfg!(target_os = "macos") { "⇧" } else { "Shift+" });
    }
    if c.cmd {
        out.push_str(if cfg!(target_os = "macos") { "⌘" } else { "Super+" });
    }
    match &c.key {
        KeyId::Char(s) => out.push_str(&s.to_uppercase()),
        KeyId::Named(n) => out.push_str(match n {
            NamedKey::Enter => "↩",
            NamedKey::Tab => "⇥",
            NamedKey::Space => "Space",
            NamedKey::Escape => "Esc",
            NamedKey::Backspace => "⌫",
            NamedKey::Delete => "⌦",
            NamedKey::ArrowUp => "↑",
            NamedKey::ArrowDown => "↓",
            NamedKey::ArrowLeft => "←",
            NamedKey::ArrowRight => "→",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PgUp",
            NamedKey::PageDown => "PgDn",
            _ => "Key",
        }),
    }
    out
}

/// Returns the user's overridden shortcut hint for `action`, if any.
pub fn hint_for(map: &BTreeMap<String, String>, action: Action) -> Option<String> {
    for (spec, name) in map {
        if parse_binding(name) == Some(Binding::Action(action)) {
            if let Some(c) = parse_chord(spec) {
                return Some(format_chord(&c));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords_and_actions() {
        let c = parse_chord("cmd+shift+h").unwrap();
        assert!(c.cmd && c.shift && !c.ctrl && !c.alt);
        assert_eq!(c.key, KeyId::Char("h".into()));

        let plus = parse_chord("cmd++").unwrap();
        assert_eq!(plus.key, KeyId::Char("+".into()));

        let tick = parse_chord("ctrl+`").unwrap();
        assert!(tick.ctrl && tick.key == KeyId::Char("`".into()));

        let arrow = parse_chord("opt+cmd+left").unwrap();
        assert!(arrow.alt && arrow.cmd && arrow.key == KeyId::Named(NamedKey::ArrowLeft));

        assert_eq!(parse_binding("split_right"), Some(Binding::Action(Action::SplitRight)));
        assert_eq!(parse_binding("focus-left"), Some(Binding::Focus(Dir::Left)));
        assert_eq!(parse_binding("none"), Some(Binding::Unbind));
        assert_eq!(parse_binding("unknown_action"), None);
    }

    #[test]
    fn hints_reflect_custom_bindings() {
        let mut map = BTreeMap::new();
        map.insert("ctrl+alt+s".into(), "split_right".into());
        let h = hint_for(&map, Action::SplitRight).unwrap();
        assert!(h.ends_with('S'));
        assert!(hint_for(&map, Action::Quit).is_none());
    }
}
