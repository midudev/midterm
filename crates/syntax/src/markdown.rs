//! Markdown por líneas. El índice solo necesita saber si estamos en YAML o en un bloque
//! de código. Los estilos en línea se calculan al pintar el tramo visible.
use super::*;

type Spans = Vec<(u32, Tok)>;

// NORMAL solo al principio del documento: un separador posterior nunca abre YAML.
const BODY: u8 = 1;
const FRONT: u8 = 2;

// En un bloque, 1 bit para el delimitador, 4 para el lenguaje y 3 para el estado
// del lexer de código. El índice 0 queda para Markdown y el 15 para cercas largas.
const TILDE: u8 = 0x80;
const INNER: u8 = 7;
const UNTYPED: u8 = 1;
const LONG: u8 = 15;
const LANGS: [&Lang; 15] =
    [&MARKDOWN, &PLAIN, &JS, &RUST, &PYTHON, &SHELL, &JSON, &YAML, &MARKUP, &CSS, &GO, &CLIKE, &SQL, &TOML, &RUBY];

fn language(info: &str) -> u8 {
    let name = info.split_ascii_whitespace().next().unwrap_or("");
    if name.len() > 32 {
        return UNTYPED;
    }
    let lang = match name.to_ascii_lowercase().as_str() {
        "bash" | "shell" | "console" => &SHELL,
        "javascript" | "typescript" => &JS,
        "python" => &PYTHON,
        "rust" => &RUST,
        ext => by_extension(ext),
    };
    LANGS.iter().position(|l| l.code() && l.name == lang.name).map_or(UNTYPED, |i| i as u8)
}

fn embedded(lang: &Lang, text: &str, state: u8, out: Option<&mut Spans>) -> u8 {
    let Some(out) = out else { return code_state(lang, text, state) };
    let next = code(lang, text, state, out);
    // Al pintar, el lenguaje del visor sigue siendo Markdown.
    if lang.keys && !lang.tags {
        for (_, tok) in out {
            if *tok == Tok::Attr {
                *tok = Tok::CodeKey;
            }
        }
    }
    next
}

pub(super) fn line(text: &str, state: u8, out: Option<&mut Spans>) -> u8 {
    if state == NORMAL && text.trim_start_matches('\u{feff}').trim_end() == "---" {
        if let Some(out) = out {
            push(out, text.len(), Tok::Marker);
        }
        return FRONT;
    }
    if state == FRONT {
        if matches!(text.trim_end(), "---" | "...") {
            if let Some(out) = out {
                push(out, text.len(), Tok::Marker);
            }
            return BODY;
        }
        // Si el primer separador era una regla o falta el cierre, retomar Markdown
        // al encontrar texto que no pueda ser una clave o una continuación de YAML.
        if text.is_empty() || text.starts_with([' ', '\t', '#', '-']) || text.contains(':') {
            if let Some(out) = out {
                embedded(&YAML, text, NORMAL, Some(out));
            }
            return FRONT;
        }
    }

    let t = text.trim_start();
    if state > INNER {
        let marker = if state & TILDE == 0 { '`' } else { '~' };
        let id = (state & !TILDE) >> 3;
        let width = if id == LONG { 4 + (state & INNER) as usize } else { 3 };
        let rest = t.trim_start_matches(marker);
        if t.len() - rest.len() >= width && rest.trim().is_empty() {
            if let Some(out) = out {
                push(out, text.len(), Tok::Marker);
            }
            return BODY;
        }
        if id == LONG || id == UNTYPED {
            if let Some(out) = out {
                push(out, text.len(), Tok::Str);
            }
            return state;
        }
        let next = embedded(LANGS[id as usize], text, state & INNER, out);
        return (state & !INNER) | next;
    }
    if t.starts_with("```") || t.starts_with("~~~") {
        let marker = t.as_bytes()[0];
        let info = t.trim_start_matches(marker as char);
        let width = t.len() - info.len();
        if marker != b'`' || !info.contains('`') {
            if let Some(out) = out {
                push(out, text.len() - info.len(), Tok::Marker);
                push(out, text.len(), Tok::Type);
            }
            let kind = if marker == b'~' { TILDE } else { 0 };
            return kind | if width == 3 { language(info) << 3 } else { (LONG << 3) | (width - 4).min(7) as u8 };
        }
    }
    if let Some(out) = out {
        body(text, t, out);
    }
    BODY
}

fn body(text: &str, t: &str, out: &mut Spans) {
    let mut i = text.len() - t.len();
    let mut base = Tok::Plain;
    let b = text.as_bytes();
    if i == b.len() {
        push(out, i, base);
        return;
    }
    if matches!(b[i], b'-' | b'*' | b'_') && t.len() >= 3 && t.bytes().all(|c| c == b[i]) {
        push(out, b.len(), Tok::Marker);
        return;
    }
    let hashes = t.bytes().take_while(|&c| c == b'#').count();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let space = |pos| b.get(pos).is_none_or(u8::is_ascii_whitespace);
    if (1..=6).contains(&hashes) && space(i + hashes) {
        i += hashes;
        push(out, i, Tok::Marker);
        base = Tok::Heading(hashes as u8);
    } else if b[i] == b'>' {
        i += 1;
        push(out, i, Tok::Keyword);
        base = Tok::Comment;
    } else if (matches!(b[i], b'-' | b'+' | b'*') && space(i + 1))
        || (digits > 0 && matches!(b.get(i + digits), Some(b'.' | b')')) && space(i + digits + 1))
    {
        i += digits + 1;
        push(out, i, Tok::Keyword);
        let rest = text[i..].trim_start();
        if matches!(rest.get(..3), Some("[ ]" | "[x]" | "[X]")) && space(text.len() - rest.len() + 3) {
            i = text.len() - rest.len() + 3;
            push(out, i, if rest.starts_with("[ ]") { Tok::Marker } else { Tok::Str });
        }
    }
    inline(text, i, base, out);
}

// Devuelve el principio del cierre. Un tramo de código admite comillas invertidas
// sueltas en su interior si se abre con dos o más.
fn closing(b: &[u8], start: usize, width: usize) -> Option<usize> {
    let c = b[start];
    let mut i = start + width;
    while i < b.len() {
        if b[i] == c {
            let end = i + b[i..].iter().take_while(|&&d| d == c).count();
            if end - i == width && (c == b'`' || !b[i - 1].is_ascii_whitespace()) {
                return Some(i);
            }
            i = end;
        } else if b[i] == b'\\' && c != b'`' {
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// Lo que se busca el final de la dirección de un enlace: una línea de `[a]([a](…` no puede costar su
/// largo al cuadrado.
const MAX_URL: usize = 8192;

fn link(b: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start + 1;
    while i < b.len() && b[i] != b']' {
        match b[i] {
            b'[' => return None,
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    if b.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = i;
    i += 2;
    let mut depth = 1;
    let max = b.len().min(i + MAX_URL);
    while i < max {
        match b[i] {
            b'(' => depth += 1,
            b')' if depth == 1 => return Some((label, i)),
            b')' => depth -= 1,
            b'\\' => i += 1,
            _ => {},
        }
        i += 1;
    }
    None
}

fn inline(text: &str, mut i: usize, base: Tok, out: &mut Spans) {
    let b = text.as_bytes();
    let mut style = base;
    let mut until = b.len();
    let mut skip = 0;
    // Marcas de énfasis (`*`, `**`, `_` y `__`) que ya no tienen cierre en lo que queda.
    let mut alone = [false; 4];
    // Hasta dónde se sabe que no hay más `>`: se busca una vez, no desde cada `<`.
    let mut no_tag = 0;
    while i < b.len() {
        if i == until {
            i += skip;
            push(out, i, Tok::Marker);
            style = base;
            until = b.len();
            continue;
        }
        let c = b[i];
        let bytes = &b[..until];
        if c == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
            i += 2;
        } else if c == b'`' || (matches!(c, b'*' | b'_') && until == b.len()) {
            let width = bytes[i..].iter().take_while(|&&d| d == c).count();
            let inside_word = c == b'_' && i > 0 && is_ident(b[i - 1]);
            if c == b'`'
                || (!inside_word && width <= 2 && bytes.get(i + width).is_some_and(|d| !d.is_ascii_whitespace()))
            {
                let kind = (c != b'`').then(|| usize::from(c == b'_') * 2 + width - 1);
                let end = if kind.is_some_and(|k| alone[k]) { None } else { closing(bytes, i, width) };
                if let Some(end) = end {
                    i += width;
                    push(out, i, Tok::Marker);
                    if c == b'`' {
                        push(out, end, Tok::Str);
                        i = end + width;
                        push(out, i, Tok::Marker);
                    } else {
                        until = end;
                        skip = width;
                        style = if width == 2 { Tok::Strong } else { Tok::Emphasis };
                    }
                    continue;
                }
                if let Some(k) = kind {
                    alone[k] = true;
                }
            }
            i += width;
        } else if c == b'[' {
            if let Some((label, end)) = link(bytes, i) {
                push(out, i + 1, Tok::Marker);
                push(out, label, Tok::Link);
                push(out, label + 2, Tok::Marker);
                push(out, end, Tok::Comment);
                i = end + 1;
                push(out, i, Tok::Marker);
                continue;
            }
            i += 1;
        } else if c == b'|' {
            i += 1;
            push(out, i, Tok::Marker);
            continue;
        } else if c == b'<' && bytes.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic() || *d == b'/') {
            if let Some(end) = (until > no_tag).then(|| find(bytes, i + 1, ">")).flatten() {
                i = end + 1;
                push(out, i, Tok::Tag);
                continue;
            }
            no_tag = no_tag.max(until);
            i += 1;
        } else {
            i += utf8_len(c);
        }
        push(out, i, style);
    }
}
