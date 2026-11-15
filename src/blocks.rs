//! Bloques de comandos (a partir de las marcas en la rejilla) y detección de enlaces.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::Term;

use crate::scanner::{parse_mark, MARK_SCHEME};

/// Id del bloque cuya marca lleva esta fila (si es una fila de prompt/comando).
pub fn row_mark<T>(term: &Term<T>, line: Line) -> Option<u64> {
    let row = &term.grid()[line];
    for col in 0..term.columns() {
        let cell = &row[Column(col)];
        if cell.extra.is_none() {
            continue;
        }
        if let Some(link) = cell.hyperlink() {
            if let Some((id, _)) = parse_mark(link.uri()) {
                return Some(id);
            }
        }
    }
    None
}

/// Busca hacia arriba (desde `line`, sin incluirla) el bloque al que pertenece.
pub fn mark_above<T>(term: &Term<T>, line: i32, limit: usize) -> Option<u64> {
    let top = term.topmost_line().0;
    let mut l = line - 1;
    let mut n = 0;
    while l >= top && n < limit {
        if let Some(id) = row_mark(term, Line(l)) {
            return Some(id);
        }
        l -= 1;
        n += 1;
    }
    None
}

/// Extensión de un bloque en líneas de la rejilla (negativas = historial).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub id: u64,
    /// Primera fila del prompt.
    pub start: i32,
    /// Última fila del prompt + comando.
    pub cmd_end: i32,
    /// Última fila de la salida.
    pub end: i32,
}

/// Recorre todo el historial y devuelve los bloques en orden.
pub fn spans<T>(term: &Term<T>) -> Vec<Span> {
    let top = term.topmost_line().0;
    let bottom = term.bottommost_line().0;
    let cursor = term.grid().cursor.point.line.0;
    let mut out: Vec<Span> = Vec::new();
    for l in top..=bottom {
        match row_mark(term, Line(l)) {
            Some(id) => match out.last_mut() {
                Some(last) if last.id == id => {
                    last.cmd_end = l;
                    last.end = l;
                },
                _ => out.push(Span { id, start: l, cmd_end: l, end: l }),
            },
            None => {
                if let Some(last) = out.last_mut() {
                    if l <= cursor {
                        last.end = l;
                    }
                }
            },
        }
    }
    out
}

/// Texto de un rango de filas, sin espacios ni líneas vacías al final.
pub fn rows_text<T>(term: &Term<T>, from: i32, to: i32) -> String {
    if to < from {
        return String::new();
    }
    let s = term.bounds_to_string(Point::new(Line(from), Column(0)), Point::new(Line(to), term.last_column()));
    let trimmed: Vec<&str> = s.lines().map(|l| l.trim_end()).collect();
    let mut end = trimmed.len();
    while end > 0 && trimmed[end - 1].is_empty() {
        end -= 1;
    }
    let mut start = 0;
    while start < end && trimmed[start].is_empty() {
        start += 1;
    }
    trimmed[start..end].join("\n")
}

pub fn span_output<T>(term: &Term<T>, s: &Span) -> String {
    rows_text(term, s.cmd_end + 1, s.end)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkHit {
    pub line: i32,
    pub start: usize,
    pub end: usize,
    pub uri: String,
}

/// Enlace bajo un punto: hipervínculo OSC 8 o URL en el texto.
pub fn link_at<T>(term: &Term<T>, p: Point) -> Option<LinkHit> {
    let cols = term.columns();
    let row = &term.grid()[p.line];
    if let Some(link) = row[p.column].hyperlink() {
        if link.uri().starts_with(MARK_SCHEME) {
            // Marca interna de bloque: no es un enlace.
        } else {
            let same = |c: usize| row[Column(c)].hyperlink().as_ref() == Some(&link);
            let mut start = p.column.0;
            while start > 0 && same(start - 1) {
                start -= 1;
            }
            let mut end = p.column.0;
            while end + 1 < cols && same(end + 1) {
                end += 1;
            }
            return Some(LinkHit { line: p.line.0, start, end, uri: link.uri().to_string() });
        }
    }

    // URL en texto plano.
    let chars: Vec<char> = (0..cols).map(|c| row[Column(c)].c).collect();
    let is_delim = |c: char| c.is_whitespace() || "\"'<>`|{}[]()".contains(c) || c == '\0';
    let col = p.column.0;
    if is_delim(chars[col]) {
        return None;
    }
    let mut start = col;
    while start > 0 && !is_delim(chars[start - 1]) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < cols && !is_delim(chars[end + 1]) {
        end += 1;
    }
    let mut token: String = chars[start..=end].iter().collect();
    while token.ends_with(['.', ',', ';', ':', '!', '?']) {
        token.pop();
        end -= 1;
    }
    let uri = if token.starts_with("http://") || token.starts_with("https://") || token.starts_with("file://") {
        token
    } else if token.starts_with("www.") && token.len() > 4 {
        format!("https://{token}")
    } else {
        return None;
    };
    if col > end {
        return None;
    }
    Some(LinkHit { line: p.line.0, start, end, uri })
}
