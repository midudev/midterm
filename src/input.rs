//! Translation of key events to byte sequences for the PTY.

use alacritty_terminal::term::TermMode;
use winit::keyboard::{Key, ModifiersState, NamedKey};

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    /// Alt acting as Meta (ESC prefix).
    pub meta: bool,
}

impl KeyMods {
    pub fn from(state: ModifiersState, alt_is_meta: bool) -> KeyMods {
        KeyMods { shift: state.shift_key(), ctrl: state.control_key(), meta: state.alt_key() && alt_is_meta }
    }

    fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.meta as u8 + 4 * self.ctrl as u8
    }
}

/// macOS-style word editing: with ⌥ alone, ←/→ jump a word and ⌫/⌦ delete one, regardless of
/// `option_as_alt` (those keys produce no characters with Option). Full-screen programs receive
/// their keys as-is, except agents (`agent`), whose input is a text field.
pub fn word_edit(key: &Key, mods: ModifiersState, mode: TermMode, agent: bool) -> Option<&'static [u8]> {
    if mods != ModifiersState::ALT || mode.contains(TermMode::ALT_SCREEN) && !agent {
        return None;
    }
    match key {
        Key::Named(NamedKey::ArrowLeft) => Some(b"\x1bb"),
        Key::Named(NamedKey::ArrowRight) => Some(b"\x1bf"),
        Key::Named(NamedKey::Backspace) => Some(b"\x1b\x7f"),
        Key::Named(NamedKey::Delete) => Some(b"\x1bd"),
        _ => None,
    }
}

/// Key event type for Kitty keyboard protocol (`REPORT_EVENT_TYPES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEventKind {
    Press,
    Repeat,
    Release,
}

/// `key`: logical key; `plain`: key without modifiers (for Ctrl/Alt + letter);
/// `text`: text produced by the keypress (with Option already composed if not Meta).
#[cfg(test)]
pub fn key_bytes(key: &Key, plain: &Key, text: Option<&str>, m: KeyMods, mode: TermMode) -> Option<Vec<u8>> {
    key_bytes_event(key, plain, text, m, mode, KeyEventKind::Press)
}

/// Encodes a key event into PTY bytes, honoring the Kitty keyboard protocol (`CSI u`) when enabled
/// by the running application (`DISAMBIGUATE_ESC_CODES`, `REPORT_ALL_KEYS_AS_ESC`,
/// `REPORT_EVENT_TYPES`, `REPORT_ASSOCIATED_TEXT`).
pub fn key_bytes_event(
    key: &Key,
    plain: &Key,
    text: Option<&str>,
    m: KeyMods,
    mode: TermMode,
    kind: KeyEventKind,
) -> Option<Vec<u8>> {
    let kitty = mode.intersects(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC);
    if kind == KeyEventKind::Release {
        if !(kitty && mode.contains(TermMode::REPORT_EVENT_TYPES)) {
            return None;
        }
        return kitty_key_bytes(key, plain, None, m, mode, kind);
    }
    if kitty {
        if let Some(b) = kitty_key_bytes(key, plain, text, m, mode, kind) {
            return Some(b);
        }
    }

    if let Key::Named(named) = key {
        if let Some(b) = named_key(*named, m, mode) {
            return Some(b);
        }
    }

    // Ctrl + character.
    if m.ctrl {
        let ch = match plain {
            Key::Character(s) => s.chars().next(),
            Key::Named(NamedKey::Space) => Some(' '),
            _ => None,
        };
        if let Some(c) = ch.and_then(ctrl_char) {
            let mut v = Vec::with_capacity(2);
            if m.meta {
                v.push(0x1b);
            }
            v.push(c);
            return Some(v);
        }
    }

    // Alt as Meta: ESC + uncomposed character.
    if m.meta {
        if let Key::Character(s) = plain {
            let s = if m.shift { s.to_uppercase() } else { s.to_string() };
            let mut v = vec![0x1b];
            v.extend_from_slice(s.as_bytes());
            return Some(v);
        }
    }

    let t = text?;
    if t.is_empty() {
        return None;
    }
    Some(t.as_bytes().to_vec())
}

/// Kitty keyboard protocol: only what would be ambiguous in the old encoding becomes an escape
/// sequence (`CSI … u`), or every key with `REPORT_ALL_KEYS_AS_ESC`. Returns `None` for what is
/// still sent the old way.
fn kitty_key_bytes(
    key: &Key,
    plain: &Key,
    text: Option<&str>,
    m: KeyMods,
    mode: TermMode,
    kind: KeyEventKind,
) -> Option<Vec<u8>> {
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let release = kind == KeyEventKind::Release;
    // Without event types, a repeat is one more press.
    let event = match kind {
        KeyEventKind::Repeat if mode.contains(TermMode::REPORT_EVENT_TYPES) => 2,
        KeyEventKind::Release => 3,
        _ => 1,
    };
    let p = m.param();
    if let Key::Named(named) = key {
        if let Some(seq) = kitty_named_key(*named, p, event) {
            return Some(seq);
        }
    }
    let (code, escape) = match (key, plain) {
        (Key::Named(NamedKey::Escape), _) => (27, true),
        // So that the shell still works if a program leaves the mode on, these three keep their
        // usual byte, and therefore cannot tell when they are released.
        (Key::Named(NamedKey::Enter), _) => (13, p > 1 && !release),
        (Key::Named(NamedKey::Tab), _) => (9, p > 1 && !release),
        (Key::Named(NamedKey::Backspace), _) => (127, p > 1 && !release),
        (Key::Named(NamedKey::Space), _) => (32, m.ctrl || m.meta || release),
        (_, Key::Character(s)) | (Key::Character(s), _) => {
            let c = s.chars().next()?;
            (c.to_lowercase().next().unwrap_or(c) as u32, m.ctrl || m.meta || release)
        },
        _ => return None,
    };
    if !all && !escape {
        return None;
    }
    let text = text.filter(|_| mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && !release);
    Some(csi_u(code, p, event, text.unwrap_or_default()))
}

fn csi_u(code: u32, mods: u8, event: u8, text: &str) -> Vec<u8> {
    let text: Vec<String> = text.chars().filter(|c| !c.is_control()).map(|c| (c as u32).to_string()).collect();
    let mut s = format!("\x1b[{code}");
    if event > 1 {
        s += &format!(";{mods}:{event}");
    } else if mods > 1 || !text.is_empty() {
        s += &format!(";{mods}");
    }
    if !text.is_empty() {
        s += &format!(";{}", text.join(":"));
    }
    s.push('u');
    s.into_bytes()
}

/// Arrows, editing, and function keys: the usual sequences, with the event if it is not a press.
fn kitty_named_key(k: NamedKey, mods: u8, event: u8) -> Option<Vec<u8>> {
    let suffix = |base: u8, tail: char| {
        match (base, mods, event) {
            (1, 1, 1) => format!("\x1b[{tail}"),
            (_, 1, 1) => format!("\x1b[{base}{tail}"),
            (_, _, 1) => format!("\x1b[{base};{mods}{tail}"),
            _ => format!("\x1b[{base};{mods}:{event}{tail}"),
        }
        .into_bytes()
    };
    Some(match k {
        NamedKey::ArrowUp => suffix(1, 'A'),
        NamedKey::ArrowDown => suffix(1, 'B'),
        NamedKey::ArrowRight => suffix(1, 'C'),
        NamedKey::ArrowLeft => suffix(1, 'D'),
        NamedKey::Home => suffix(1, 'H'),
        NamedKey::End => suffix(1, 'F'),
        NamedKey::Insert => suffix(2, '~'),
        NamedKey::Delete => suffix(3, '~'),
        NamedKey::PageUp => suffix(5, '~'),
        NamedKey::PageDown => suffix(6, '~'),
        NamedKey::F1 => suffix(1, 'P'),
        NamedKey::F2 => suffix(1, 'Q'),
        NamedKey::F3 => suffix(13, '~'),
        NamedKey::F4 => suffix(1, 'S'),
        NamedKey::F5 => suffix(15, '~'),
        NamedKey::F6 => suffix(17, '~'),
        NamedKey::F7 => suffix(18, '~'),
        NamedKey::F8 => suffix(19, '~'),
        NamedKey::F9 => suffix(20, '~'),
        NamedKey::F10 => suffix(21, '~'),
        NamedKey::F11 => suffix(23, '~'),
        NamedKey::F12 => suffix(24, '~'),
        _ => return None,
    })
}

fn ctrl_char(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn named_key(k: NamedKey, m: KeyMods, mode: TermMode) -> Option<Vec<u8>> {
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let p = m.param();
    let csi_letter = |c: char| -> Vec<u8> {
        if p > 1 {
            format!("\x1b[1;{p}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if p > 1 {
            format!("\x1b[{n};{p}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let ss3 = |c: char| -> Vec<u8> {
        if p > 1 {
            format!("\x1b[1;{p}{c}").into_bytes()
        } else {
            format!("\x1bO{c}").into_bytes()
        }
    };
    let esc = |b: &[u8]| -> Vec<u8> {
        let mut v = Vec::new();
        if m.meta {
            v.push(0x1b);
        }
        v.extend_from_slice(b);
        v
    };
    Some(match k {
        NamedKey::Enter => {
            // Shift+Enter → ESC CR: newline in zsh, Claude Code, etc.
            if m.shift {
                b"\x1b\r".to_vec()
            } else {
                esc(b"\r")
            }
        },
        NamedKey::Backspace => {
            if m.ctrl {
                esc(b"\x08")
            } else {
                esc(b"\x7f")
            }
        },
        NamedKey::Tab => {
            if m.shift {
                b"\x1b[Z".to_vec()
            } else {
                esc(b"\t")
            }
        },
        NamedKey::Escape => esc(b"\x1b"),
        NamedKey::Space => {
            if m.ctrl {
                esc(b"\x00")
            } else {
                esc(b" ")
            }
        },
        NamedKey::ArrowUp => csi_letter('A'),
        NamedKey::ArrowDown => csi_letter('B'),
        NamedKey::ArrowRight => csi_letter('C'),
        NamedKey::ArrowLeft => csi_letter('D'),
        NamedKey::Home => csi_letter('H'),
        NamedKey::End => csi_letter('F'),
        NamedKey::Insert => tilde(2),
        NamedKey::Delete => tilde(3),
        NamedKey::PageUp => tilde(5),
        NamedKey::PageDown => tilde(6),
        NamedKey::F1 => ss3('P'),
        NamedKey::F2 => ss3('Q'),
        NamedKey::F3 => ss3('R'),
        NamedKey::F4 => ss3('S'),
        NamedKey::F5 => tilde(15),
        NamedKey::F6 => tilde(17),
        NamedKey::F7 => tilde(18),
        NamedKey::F8 => tilde(19),
        NamedKey::F9 => tilde(20),
        NamedKey::F10 => tilde(21),
        NamedKey::F11 => tilde(23),
        NamedKey::F12 => tilde(24),
        _ => return None,
    })
}

/// What can be sent to the PTY from untyped text (pasted, dropped, or a prompt): no control
/// characters except newlines (always `\n`) and tabs. An ESC would close bracketed paste early
/// (`\e[201~`) and a ^C aborts it even inside its markers (the terminal turns it into SIGINT
/// before the shell reads it): in both cases, whatever follows would arrive as typed input,
/// including its Enter.
pub fn plain_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// Paste: with bracketed paste if requested by the application.
pub fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let text = plain_text(text);
    if mode.contains(TermMode::BRACKETED_PASTE) {
        [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat()
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

/// Clear the edit line without sending Ctrl+U as literal text to the Windows console.
/// End and Ctrl+Home also delete anything to the right of the cursor.
pub fn clear_command(_shell: &str) -> &'static [u8] {
    #[cfg(windows)]
    if matches!(_shell, "pwsh" | "powershell" | "cmd") {
        return b"\x1b[F\x1b[1;5H";
    }
    b"\x15"
}

/// Bytes that place `cmd` on the prompt in place of whatever was there, and execute it if `run`
/// is true. If it contains newlines or tabs (which would act as Enter or completion if typed),
/// it is sent as a paste. Returns `None` if it cannot arrive verbatim: other control characters,
/// replacement characters lost while reading, or no bracketed paste in the shell. A modified
/// command is never executed.
pub fn command_bytes(shell: &str, cmd: &str, run: bool, mode: TermMode) -> Option<Vec<u8>> {
    if cmd.contains('\u{fffd}') || plain_text(cmd) != cmd {
        return None;
    }
    let mut bytes = clear_command(shell).to_vec();
    if !cmd.contains(['\n', '\t']) {
        bytes.extend_from_slice(cmd.as_bytes());
    } else if mode.contains(TermMode::BRACKETED_PASTE) {
        bytes.extend(paste_bytes(cmd, mode));
    } else {
        return None;
    }
    if run {
        bytes.push(b'\r');
    }
    Some(bytes)
}

/// Composed or pasted text for a single-line field: outer line breaks are dropped and the rest,
/// like any other control character, become spaces.
pub fn one_line(text: &str) -> String {
    text.trim_matches(['\r', '\n']).replace("\r\n", " ").replace(char::is_control, " ")
}

/// Escaped, space-separated paths (dropped files or files copied in Finder).
/// Skips paths containing control characters to prevent command injection in PTYs without bracketed paste.
pub fn quote_paths(paths: &[std::path::PathBuf], _shell: &str) -> String {
    #[cfg(windows)]
    if matches!(_shell, "pwsh" | "powershell" | "cmd" | "bash" | "wsl") {
        return paths
            .iter()
            .filter_map(|p| crate::pane::windows::path_argument(_shell, p))
            .collect::<Vec<_>>()
            .join(" ");
    }
    paths
        .iter()
        .filter_map(|p| {
            let s = p.to_string_lossy();
            (!s.contains(char::is_control)).then(|| shell_quote(&s))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Escapes a path for pasting into the shell (drag-and-drop files).
pub fn shell_quote(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c)) {
        path.to_string()
    } else {
        quoted(path)
    }
}

/// A single-quoted argument parsed identically by sh, bash, zsh, and fish. In fish, backslashes
/// also escape inside single quotes (`'a\'` stays unclosed and what follows becomes part of the
/// command), so backslashes are placed outside the quotes just like apostrophes.
pub fn quoted(s: &str) -> String {
    let parts: Vec<String> = s.split('\'').map(|p| p.replace('\\', r"'\\'")).collect();
    format!("'{}'", parts.join(r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    fn ch(s: &str) -> Key {
        Key::Character(SmolStr::new(s))
    }

    #[test]
    fn arrows_and_modes() {
        let m = KeyMods::default();
        let k = Key::Named(NamedKey::ArrowUp);
        assert_eq!(key_bytes(&k, &k, None, m, TermMode::empty()).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(&k, &k, None, m, TermMode::APP_CURSOR).unwrap(), b"\x1bOA");
        let shift = KeyMods { shift: true, ..m };
        assert_eq!(key_bytes(&k, &k, None, shift, TermMode::APP_CURSOR).unwrap(), b"\x1b[1;2A");
    }

    #[test]
    fn option_edits_by_words_in_shells_and_agents() {
        let (alt, full) = (ModifiersState::ALT, TermMode::ALT_SCREEN);
        let word = |k, mods, mode, agent| word_edit(&Key::Named(k), mods, mode, agent);
        for (k, seq) in [
            (NamedKey::ArrowLeft, b"\x1bb".as_slice()),
            (NamedKey::ArrowRight, b"\x1bf"),
            (NamedKey::Backspace, b"\x1b\x7f"),
            (NamedKey::Delete, b"\x1bd"),
        ] {
            assert_eq!(word(k, alt, TermMode::empty(), false), Some(seq));
            assert_eq!(word(k, alt, full, true), Some(seq), "un agente a pantalla completa");
            assert_eq!(word(k, alt, full, false), None, "vim o less reciben su tecla");
            assert_eq!(word(k, ModifiersState::empty(), full, true), None);
            assert_eq!(word(k, alt | ModifiersState::SHIFT, TermMode::empty(), true), None);
        }
        assert_eq!(word(NamedKey::ArrowUp, alt, full, true), None);
        assert_eq!(word_edit(&ch("m"), alt, full, true), None);
    }

    #[test]
    fn ctrl_and_meta() {
        let ctrl = KeyMods { ctrl: true, ..Default::default() };
        assert_eq!(key_bytes(&ch("c"), &ch("c"), Some("c"), ctrl, TermMode::empty()).unwrap(), vec![3]);
        let meta = KeyMods { meta: true, ..Default::default() };
        assert_eq!(key_bytes(&ch("b"), &ch("b"), Some("b"), meta, TermMode::empty()).unwrap(), b"\x1bb");
        // Option without Meta (Spanish keyboard): Option+2 = "@"
        let none = KeyMods::default();
        assert_eq!(key_bytes(&ch("@"), &ch("2"), Some("@"), none, TermMode::empty()).unwrap(), b"@");
    }

    #[test]
    fn enter_variants() {
        let k = Key::Named(NamedKey::Enter);
        assert_eq!(key_bytes(&k, &k, Some("\r"), KeyMods::default(), TermMode::empty()).unwrap(), b"\r");
        let shift = KeyMods { shift: true, ..Default::default() };
        assert_eq!(key_bytes(&k, &k, Some("\r"), shift, TermMode::empty()).unwrap(), b"\x1b\r");
    }

    #[test]
    fn a_command_goes_back_as_it_was_or_not_at_all() {
        let (plain, bracketed) = (TermMode::empty(), TermMode::BRACKETED_PASTE);
        let go = |cmd: &str, mode| command_bytes("zsh", cmd, true, mode);
        assert_eq!(go("ls -la", plain).unwrap(), b"\x15ls -la\r");
        assert_eq!(command_bytes("zsh", "ls", false, bracketed).unwrap(), b"\x15ls");
        // Multiple lines: only as a paste, which the shell does not execute. Never joined into one.
        let two = "rm -rf build\ncp -r src out";
        assert_eq!(go(two, bracketed).unwrap(), b"\x15\x1b[200~rm -rf build\ncp -r src out\x1b[201~\r");
        assert_eq!(go(two, plain), None);
        assert_eq!(go("a\tb", plain), None);
        for altered in ["a\x1bb", "a\x03b", "a\rb", "rm \u{fffd}", "a\u{85}b"] {
            assert_eq!(go(altered, bracketed), None, "{altered:?}");
        }
    }

    #[test]
    fn paste() {
        assert_eq!(paste_bytes("a\nb", TermMode::empty()), b"a\rb");
        assert_eq!(paste_bytes("x\x1by", TermMode::BRACKETED_PASTE), b"\x1b[200~xy\x1b[201~");
        // A ^C would break out of paste and execute what follows. Strip C0, DEL, and C1.
        let evil = "a\x03b\x1b[201~\x00\x04\x15\x7f\u{9b}201~\tc\r\nd\re";
        assert_eq!(paste_bytes(evil, TermMode::BRACKETED_PASTE), b"\x1b[200~ab[201~201~\tc\nd\ne\x1b[201~");
        assert_eq!(paste_bytes(evil, TermMode::empty()), b"ab[201~201~\tc\rd\re");
        // Empty paste: Claude Code treats this as "there is an image in the clipboard".
        assert_eq!(paste_bytes("", TermMode::BRACKETED_PASTE), b"\x1b[200~\x1b[201~");
        let paths = ["/tmp/ok.png".into(), "/tmp/Captura ñ.png".into(), "/tmp/evil\r\nid".into()];
        assert_eq!(quote_paths(&paths, "bash"), "/tmp/ok.png '/tmp/Captura ñ.png'");
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("/tmp/ok.txt"), "/tmp/ok.txt");
        assert_eq!(shell_quote(r"/tmp/a\"), r"'/tmp/a'\\''");
    }

    #[test]
    fn text_for_a_single_line_field() {
        assert_eq!(one_line("cargo test\n"), "cargo test");
        assert_eq!(one_line("\r\none\r\ntwo\nthree\t4\x1b"), "one two three 4 ");
        assert_eq!(one_line(" ñandú 👍 "), " ñandú 👍 ");
    }

    #[test]
    fn kitty_protocol() {
        let (dis, all, text) =
            (TermMode::DISAMBIGUATE_ESC_CODES, TermMode::REPORT_ALL_KEYS_AS_ESC, TermMode::REPORT_ASSOCIATED_TEXT);
        let events = dis | TermMode::REPORT_EVENT_TYPES;
        let none = KeyMods::default();
        let (ctrl, shift) = (KeyMods { ctrl: true, ..none }, KeyMods { shift: true, ..none });
        let named = |k: NamedKey, m, mode, kind| {
            let typed = (k == NamedKey::Space).then_some(" ");
            let bytes = key_bytes_event(&Key::Named(k), &Key::Named(k), typed, m, mode, kind);
            String::from_utf8(bytes.unwrap_or_default()).unwrap()
        };
        let letter = |c: &str, m, mode, kind| {
            let bytes = key_bytes_event(&ch(c), &ch(&c.to_lowercase()), Some(c), m, mode, kind);
            String::from_utf8(bytes.unwrap_or_default()).unwrap()
        };
        use KeyEventKind::{Press, Release, Repeat};
        use NamedKey::{ArrowUp, Backspace, Enter, Escape, Space, Tab, F1, F5};

        // What collides in the old encoding stops colliding. The rest stays the same.
        assert_eq!(letter("i", ctrl, dis, Press), "\x1b[105;5u");
        assert_eq!(named(Tab, none, dis, Press), "\t");
        assert_eq!(named(Escape, none, dis, Press), "\x1b[27u");
        assert_eq!(named(Enter, none, dis, Press), "\r");
        assert_eq!(named(Enter, shift, dis, Press), "\x1b[13;2u");
        assert_eq!(named(Enter, ctrl, dis, Press), "\x1b[13;5u");
        assert_eq!(letter("A", shift, dis, Press), "A");
        assert_eq!(named(Space, shift, dis, Press), " ");
        assert_eq!(named(Space, ctrl, dis, Press), "\x1b[32;5u");
        assert_eq!(named(ArrowUp, none, dis | TermMode::APP_CURSOR, Press), "\x1b[A");
        assert_eq!(named(ArrowUp, ctrl, dis, Press), "\x1b[1;5A");
        assert_eq!(named(F1, none, dis, Press), "\x1b[P");
        assert_eq!(named(F5, shift, dis, Press), "\x1b[15;2~");

        // Repeats and releases only if asked for. Held text is still text.
        assert_eq!(letter("a", none, dis, Release), "");
        assert_eq!(named(ArrowUp, none, dis, Repeat), "\x1b[A");
        assert_eq!(letter("a", none, events, Repeat), "a");
        assert_eq!(letter("a", ctrl, events, Repeat), "\x1b[97;5:2u");
        assert_eq!(letter("a", none, events, Release), "\x1b[97;1:3u");
        assert_eq!(named(ArrowUp, none, events, Release), "\x1b[1;1:3A");
        // Enter would reach the shell that started the program as garbage.
        for key in [Enter, Tab, Backspace] {
            assert_eq!(named(key, none, events, Release), "");
            assert_eq!(named(key, shift, events, Release), "");
        }
        assert_eq!(named(Enter, none, events | all, Release), "\x1b[13;1:3u");

        assert_eq!(letter("a", none, dis | all, Press), "\x1b[97u");
        assert_eq!(letter("A", shift, dis | all | text, Press), "\x1b[97;2;65u");
        assert_eq!(named(Enter, none, dis | all | text, Press), "\x1b[13u");
    }
}
