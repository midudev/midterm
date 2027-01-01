//! Traducción de teclas a secuencias de bytes para el PTY.

use alacritty_terminal::term::TermMode;
use winit::keyboard::{Key, ModifiersState, NamedKey};

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    /// Alt actuando como Meta (prefijo ESC).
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

/// `key`: tecla lógica; `plain`: tecla sin modificadores (para Ctrl/Alt + letra);
/// `text`: texto producido por la pulsación (con Option ya compuesto si no es Meta).
pub fn key_bytes(key: &Key, plain: &Key, text: Option<&str>, m: KeyMods, mode: TermMode) -> Option<Vec<u8>> {
    if let Key::Named(named) = key {
        if let Some(b) = named_key(*named, m, mode) {
            return Some(b);
        }
    }

    // Ctrl + carácter.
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

    // Alt como Meta: ESC + carácter sin componer.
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
            // Shift+Enter → ESC CR: nueva línea en zsh, Claude Code, etc.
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

/// Lo que se puede mandar al PTY de un texto que no se ha tecleado (pegado, soltado, un prompt):
/// sin caracteres de control, salvo saltos de línea (siempre «\n») y tabuladores. Un ESC cerraría
/// el pegado antes de tiempo («\e[201~») y un ^C lo corta aunque vaya entre sus marcas (el terminal
/// lo convierte en SIGINT antes de que la shell lo lea): en los dos casos, lo que sigue llegaría
/// como tecleado, con su Enter.
pub fn plain_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// Pegado: con "bracketed paste" si la aplicación lo pide.
pub fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let text = plain_text(text);
    if mode.contains(TermMode::BRACKETED_PASTE) {
        [b"\x1b[200~", text.as_bytes(), b"\x1b[201~"].concat()
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

/// Sustituir la línea de edición sin enviar Ctrl+U como texto a la consola de
/// Windows. Fin y Ctrl+Inicio borran también lo que queda a la derecha del cursor.
pub fn clear_command(_shell: &str) -> &'static [u8] {
    #[cfg(windows)]
    if matches!(_shell, "pwsh" | "powershell" | "cmd") {
        return b"\x1b[F\x1b[1;5H";
    }
    b"\x15"
}

/// Bytes que dejan `cmd` escrita en el prompt, en lugar de lo que hubiera, y con `run` la ejecutan.
/// Si lleva saltos de línea o tabuladores (que tecleados serían un Enter y un completado) va como
/// pegado. `None` si no puede llegar tal cual: con otros caracteres de control, con letras que se
/// perdieron al leerla o sin bracketed paste en la shell. Otra orden parecida no se ejecuta nunca.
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

/// Rutas escapadas y separadas por espacios (ficheros soltados o copiados en Finder).
/// Omite rutas con caracteres de control para evitar inyección de órdenes en PTY sin bracketed paste.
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

/// Escapa una ruta para pegarla en la shell (arrastrar y soltar ficheros).
pub fn shell_quote(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c)) {
        path.to_string()
    } else {
        quoted(path)
    }
}

/// Un argumento entre comillas simples que sh, bash, zsh y fish leen igual. En fish la barra
/// invertida escapa también dentro de las comillas (`'a\'` se queda sin cerrar y lo de detrás pasa a ser
/// parte de la orden), así que va fuera de ellas, como el apóstrofo.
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
    fn ctrl_and_meta() {
        let ctrl = KeyMods { ctrl: true, ..Default::default() };
        assert_eq!(key_bytes(&ch("c"), &ch("c"), Some("c"), ctrl, TermMode::empty()).unwrap(), vec![3]);
        let meta = KeyMods { meta: true, ..Default::default() };
        assert_eq!(key_bytes(&ch("b"), &ch("b"), Some("b"), meta, TermMode::empty()).unwrap(), b"\x1bb");
        // Option sin Meta (teclado español): Option+2 = "@"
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
        // Varias líneas: solo como pegado, que la shell no interpreta. Nunca unidas en una.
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
        // Un ^C cortaría el pegado y lo de detrás se ejecutaría. Ni C0, ni DEL, ni C1.
        let evil = "a\x03b\x1b[201~\x00\x04\x15\x7f\u{9b}201~\tc\r\nd\re";
        assert_eq!(paste_bytes(evil, TermMode::BRACKETED_PASTE), b"\x1b[200~ab[201~201~\tc\nd\ne\x1b[201~");
        assert_eq!(paste_bytes(evil, TermMode::empty()), b"ab[201~201~\tc\rd\re");
        // Pegado vacío: Claude Code lo toma como «hay una imagen en el portapapeles».
        assert_eq!(paste_bytes("", TermMode::BRACKETED_PASTE), b"\x1b[200~\x1b[201~");
        let paths = ["/tmp/ok.png".into(), "/tmp/Captura ñ.png".into(), "/tmp/evil\r\nid".into()];
        assert_eq!(quote_paths(&paths, "bash"), "/tmp/ok.png '/tmp/Captura ñ.png'");
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("/tmp/ok.txt"), "/tmp/ok.txt");
        assert_eq!(shell_quote(r"/tmp/a\"), r"'/tmp/a'\\''");
    }
}
