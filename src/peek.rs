//! Vista previa de ficheros al pasar el ratón por una ruta (como Quick Peek de better-claude).
//!
//! Una ruta que existe en la salida (`ls`, `git status`, un compilador, Claude Code…) se subraya
//! al pasar el ratón por encima y, al poco, se abre junto al puntero una tarjeta con lo que hay
//! dentro: las primeras líneas coloreadas si es código o texto (las de alrededor si la ruta lleva
//! `:línea`), la miniatura de Quick Look si es una imagen, un vídeo o un PDF, y las primeras
//! entradas si es una carpeta. Un clic entra en la carpeta (`cd`) o abre el fichero (el texto, en midterm),
//! ⌘ clic la muestra en el Finder y ⌘⌥ clic la abre.
//!
//! Las rutas relativas se buscan en la carpeta de la shell. Todo lo lento (leer el fichero,
//! la miniatura) va en otro hilo; lo último que se ha visto queda en una caché pequeña.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::Term;
use unicode_width::UnicodeWidthChar;
use winit::event_loop::EventLoopProxy;

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{self, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::pane::UserEvent;
use crate::quicklook::{self, Thumb};
use crate::renderer::{L_DECOR, L_TOP};
use crate::syntax::{self, Tok};

/// Lo que tarda en abrirse la tarjeta desde que el ratón llega a una ruta.
pub const DELAY: Duration = Duration::from_millis(200);
/// Líneas de código que se enseñan.
const CODE_LINES: usize = 20;
/// Entradas de una carpeta.
const DIR_ENTRIES: usize = 12;
/// Entradas que se cuentan como mucho («5000+ elementos»).
const DIR_COUNT: usize = 5000;
/// Los ficheros de texto hasta este tamaño se leen enteros (para contar sus líneas); de los
/// mayores solo el principio.
const FULL_READ: u64 = 1 << 20;
const HEAD_READ: u64 = 64 * 1024;
/// Caracteres de cada línea que se colorean (el resto no cabe en la tarjeta).
const LINE_CHARS: usize = 300;
/// Filas unidas por el ajuste automático que se miran para encontrar una ruta partida.
const MAX_WRAP_ROWS: i32 = 8;
/// Vistas previas que se guardan y lo que pueden ocupar sus miniaturas.
const CACHE: usize = 12;
const CACHE_BYTES: usize = 8 << 20;
const TAB: usize = 4;

/// Extensiones que se enseñan con su miniatura aunque sean texto (SVG, RTF) o que no merece la
/// pena leer como texto.
const PICTURES: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "svg", "psd",
    "pdf", "eps", "ai", "mp4", "mov", "m4v", "avi", "mkv", "webm", "mp3", "m4a", "wav", "aif", "aiff", "flac", "ogg",
    "rtf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "key", "pages", "numbers", "zip", "dmg", "pkg", "sketch",
    "usdz", "ttf", "otf", "woff", "woff2",
];

// ───────────────────────── Rutas en la rejilla ─────────────────────────

/// Tramo de la ruta en una fila de la rejilla (columnas `start..=end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub line: i32,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PathHit {
    /// Una por fila: una ruta larga puede seguir en la fila de abajo.
    pub runs: Vec<Run>,
    pub path: PathBuf,
    /// La línea de `ruta:42` (o `ruta:42:7`).
    pub line_no: Option<usize>,
}

/// Datos extraídos de la línea lógica bajo el ratón para resolver rutas fuera del lock del terminal.
pub enum LineExtract {
    Link(PathHit),
    Text { chars: Vec<char>, at: Vec<(i32, usize, bool)>, i: usize, a: usize, b: usize },
}

/// Extrae el enlace o la línea lógica bajo `p` sin tocar el sistema de ficheros.
pub fn extract_line<T>(term: &Term<T>, p: Point) -> Option<LineExtract> {
    let cols = term.columns();
    let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
    if cols == 0 || p.line.0 < top || p.line.0 > bottom || p.column.0 >= cols {
        return None;
    }
    let grid = term.grid();
    // `ls --hyperlink` y algunos agentes muestran una etiqueta distinta de la ruta real.
    if let Some(link) = grid[p.line][p.column].hyperlink().filter(|l| l.uri().starts_with("file://")) {
        let (path, line_no) = local_source_url(link.uri())?;
        let hit = crate::blocks::link_at(term, p)?;
        let runs = vec![Run { line: hit.line, start: hit.start, end: hit.end }];
        return Some(LineExtract::Link(PathHit { runs, path, line_no }));
    }
    let cell = &grid[p.line][p.column];
    if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        && (!plain(cell) || matches!(cell.c, '\0' | '\t') || cell.c.is_whitespace())
    {
        return None;
    }
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut first = p.line.0;
    while first > top && p.line.0 - first < MAX_WRAP_ROWS && wraps(first - 1) {
        first -= 1;
    }
    let mut last = p.line.0;
    while last < bottom && last - p.line.0 < MAX_WRAP_ROWS && wraps(last) {
        last += 1;
    }

    // La línea lógica como texto, con la celda de cada carácter.
    let mut chars = Vec::with_capacity(cols);
    let mut at: Vec<(i32, usize, bool)> = Vec::with_capacity(cols);
    let mut here = None;
    for l in first..=last {
        let row = &grid[Line(l)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            let is_here = l == p.line.0 && c == p.column.0;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                if is_here {
                    here = chars.len().checked_sub(1);
                }
                continue;
            }
            if is_here {
                if !plain(cell) {
                    return None;
                }
                here = Some(chars.len());
            }
            chars.push(match cell.c {
                '\0' | '\t' => ' ',
                c => c,
            });
            at.push((l, c, cell.flags.contains(Flags::WIDE_CHAR)));
        }
    }
    let i = here?;
    if chars[i].is_whitespace() {
        return None;
    }
    let (mut a, mut b) = (i, i);
    while a > 0 && !chars[a - 1].is_whitespace() {
        a -= 1;
    }
    while b + 1 < chars.len() && !chars[b + 1].is_whitespace() {
        b += 1;
    }
    Some(LineExtract::Text { chars, at, i, a, b })
}

/// Resuelve la ruta a partir de una línea ya extraída (fuera del lock del terminal).
pub fn path_from_extract(ext: LineExtract, bases: &[PathBuf]) -> Option<PathHit> {
    match ext {
        LineExtract::Link(hit) => Some(hit),
        LineExtract::Text { chars, at, i, a, b } => {
            let (s, e, path, line_no) = candidate(&chars, a, b, i, bases).or_else(|| spaced(&chars, a, b, i, bases))?;
            let mut runs: Vec<Run> = Vec::new();
            for &(line, col, wide) in &at[s..=e] {
                let end = col + wide as usize;
                match runs.last_mut() {
                    Some(r) if r.line == line => r.end = end,
                    _ => runs.push(Run { line, start: col, end }),
                }
            }
            Some(PathHit { runs, path, line_no })
        },
    }
}

/// Ruta que existe bajo el punto `p`. Las relativas se buscan en `bases`, en orden.
#[cfg(test)]
pub fn path_at<T>(term: &Term<T>, p: Point, bases: &[PathBuf]) -> Option<PathHit> {
    path_from_extract(extract_line(term, p)?, bases)
}

/// El destino de un enlace OSC 8 a un fichero de código, con su línea (`#L42`).
fn local_source_url(uri: &str) -> Option<(PathBuf, Option<usize>)> {
    file_url(uri).filter(|(path, _)| crate::source::supported(path) && path.is_file())
}

/// La ruta de una URL `file://` de esta máquina, incluidos espacios escapados, y la línea de
/// `#L42`. `file://` con la máquina vacía, `localhost` o esta misma; con espacios sin escapar no
/// es una URL.
pub fn file_url(uri: &str) -> Option<(PathBuf, Option<usize>)> {
    use std::sync::OnceLock;
    static HOST: OnceLock<String> = OnceLock::new();

    // `get`: el enlace puede ser cualquier cosa (`smb://é…`), y cortar a mitad de un carácter
    // haría saltar la app entera.
    if !uri.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://"))
        || uri.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let (rest, anchor) = match uri[7..].split_once('#') {
        Some((r, a)) => (r, Some(a)),
        None => (&uri[7..], None),
    };
    let rest = rest.split('?').next().unwrap_or("");
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    if !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
        && !host.eq_ignore_ascii_case(HOST.get_or_init(crate::os::hostname))
    {
        return None;
    }
    let decoded = percent_decode(path)?;
    if decoded.contains(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    let path = {
        // RFC 8089: file:///C:/Projects/foo.rs. Nunca consultar una UNC, un
        // dispositivo o un flujo de datos alternativo al pasar por un OSC 8.
        let local = decoded.strip_prefix('/')?;
        if !local_drive_path(local) { return None; }
        PathBuf::from(local)
    };
    #[cfg(unix)]
    let path = PathBuf::from(decoded);
    if !path.is_absolute() {
        return None;
    }
    let line = anchor.and_then(|a| a.strip_prefix('L')?.parse().ok());
    Some((path, line))
}

/// `%20` → espacio, como en las URL. `None` si un `%` no va seguido de dos cifras hexadecimales
/// o lo que sale no es UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// Celda sin enlace: ni OSC 8 (eso se abre con ⌘ clic) ni chip del prompt.
fn plain(cell: &Cell) -> bool {
    if cell.extra.is_none() {
        return true;
    }
    match cell.hyperlink() {
        None => true,
        Some(l) => matches!(crate::scanner::parse_mark(l.uri()), Some((_, None))),
    }
}

/// Nombres con espacios («Screen Studio Projects»): en las columnas de `ls` los separan dos
/// espacios o más, así que se prueban las palabras vecinas separadas por uno solo.
fn spaced(chars: &[char], a: usize, b: usize, here: usize, cwd: &[PathBuf]) -> Option<Found> {
    let mut words = vec![(a, b)];
    let mut k = 0;
    let mut s = a;
    while words.len() < 6 && s >= 2 && chars[s - 1] == ' ' && !chars[s - 2].is_whitespace() {
        let e = s - 2;
        let mut st = e;
        while st > 0 && !chars[st - 1].is_whitespace() {
            st -= 1;
        }
        words.insert(0, (st, e));
        k += 1;
        s = st;
    }
    let mut e = b;
    while words.len() < k + 7 && e + 2 < chars.len() && chars[e + 1] == ' ' && !chars[e + 2].is_whitespace() {
        let st = e + 2;
        let mut en = st;
        while en + 1 < chars.len() && !chars[en + 1].is_whitespace() {
            en += 1;
        }
        words.push((st, en));
        e = en;
    }
    for len in 2..=words.len() {
        for first in k.saturating_sub(len - 1)..=k {
            let last = first + len - 1;
            if last < words.len() {
                if let Some(f) = candidate(chars, words[first].0, words[last].1, here, cwd) {
                    return Some(f);
                }
            }
        }
    }
    None
}

/// (primer carácter, último carácter subrayado, ruta, línea)
type Found = (usize, usize, PathBuf, Option<usize>);

/// Ruta en `chars[a..=b]` sin lo que la rodea en el texto: comillas, paréntesis, puntuación
/// final y `:línea:columna`. `here` (el carácter bajo el ratón) tiene que caer dentro.
fn candidate(chars: &[char], a: usize, b: usize, here: usize, cwd: &[PathBuf]) -> Option<Found> {
    let (mut s, mut e) = (a, b);
    while s < e && "\"'`(<[{".contains(chars[s]) {
        s += 1;
    }
    while e > s {
        let c = chars[e];
        let dot = c == '.' && !matches!(chars[e - 1], '.' | '/');
        if "\"'`)>]},;!?:".contains(c) || dot {
            e -= 1;
        } else {
            break;
        }
    }
    if here < s {
        return None;
    }
    let text = |from: usize, to: usize| chars[from..=to].iter().collect::<String>();
    if here <= e {
        if let Some(p) = resolve(&text(s, e), cwd) {
            return Some((s, e, p, None));
        }
        // `ls -F` marca los ejecutables, enlaces… con un carácter al final.
        if e > s && "*@|=".contains(chars[e]) {
            if let Some(p) = resolve(&text(s, e - 1), cwd) {
                return Some((s, e - 1, p, None));
            }
        }
        // `git diff`: a/ruta y b/ruta.
        if e > s + 2 && matches!(chars[s], 'a' | 'b') && chars[s + 1] == '/' && here >= s + 2 {
            if let Some(p) = resolve(&text(s + 2, e), cwd) {
                return Some((s + 2, e, p, None));
            }
        }
    }
    // ruta:línea[:columna] (compiladores, grep -n, Claude Code).
    let drive = cfg!(windows) && s + 2 <= e && chars[s].is_ascii_alphabetic() && chars[s + 1] == ':'
        && matches!(chars[s + 2], '/' | '\\');
    let start = if drive { s + 2 } else { s };
    let colon = start + chars[start..=e].iter().position(|&c| c == ':')?;
    let digits_end = |from: usize| (from..=e).find(|&j| !chars[j].is_ascii_digit()).unwrap_or(e + 1);
    let after = digits_end(colon + 1);
    if colon == s || after == colon + 1 {
        return None;
    }
    let n: usize = text(colon + 1, after - 1).parse().ok()?;
    let mut end = after - 1;
    if after <= e && chars[after] == ':' {
        let col_end = digits_end(after + 1);
        if col_end > after + 1 {
            end = col_end - 1;
        }
    }
    if here > end {
        return None;
    }
    let p = resolve(&text(s, colon - 1), cwd)?;
    Some((s, end, p, Some(n)))
}

#[cfg(windows)]
fn local_drive_path(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        && !text[2..].contains(':')
        && !text.contains(char::is_control)
        && !text.split(['/', '\\']).any(|seg| seg.ends_with(' ') || (seg.ends_with('.') && seg != "." && seg != ".."))
}

/// La ruta, si lleva a algún sitio.
fn resolve(text: &str, bases: &[PathBuf]) -> Option<PathBuf> {
    if text.is_empty() || text.len() > 1024 || text.contains("://") {
        return None;
    }
    let exists = |p: PathBuf| {
        #[cfg(windows)]
        if !local_drive_path(&p.to_string_lossy()) { return None; }
        std::fs::metadata(&p).is_ok().then_some(p)
    };
    #[cfg(windows)]
    if local_drive_path(text) { return exists(PathBuf::from(text)); }
    if text == "~" || text.starts_with("~/") || text.starts_with('/') {
        return exists(expand(text, None));
    }
    bases.iter().find_map(|b| exists(b.join(text)))
}

/// `~` y rutas relativas a `cwd`.
fn expand(text: &str, cwd: Option<&Path>) -> PathBuf {
    if text == "~" {
        crate::config::home_dir()
    } else if let Some(rest) = text.strip_prefix("~/") {
        crate::config::home_dir().join(rest)
    } else {
        match cwd {
            Some(c) => c.join(text),
            None => PathBuf::from(text),
        }
    }
}

/// Dónde buscar las rutas relativas de la salida de `command`: la carpeta de la shell y las
/// carpetas que el comando recibe (`ls src` lista nombres relativos a `src`).
pub fn bases(cwd: Option<PathBuf>, command: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = cwd.iter().cloned().collect();
    for arg in command.unwrap_or("").split_whitespace() {
        let arg = arg.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '(' | ')'));
        if out.len() >= 5 || arg.is_empty() || arg.starts_with('-') || arg.contains(['*', '?', '$', '|', '&', '>', '<'])
        {
            continue;
        }
        let dir = expand(arg, cwd.as_deref());
        if dir.is_dir() && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

// ───────────────────────── Contenido ─────────────────────────

pub struct Preview {
    /// Para subir la miniatura una sola vez.
    pub id: u64,
    pub name: String,
    /// Carpeta que lo contiene, con `~`.
    pub folder: String,
    /// «Rust · 120 líneas · 4,2 KB · hace 2 min»
    pub meta: String,
    pub dir: bool,
    pub body: Body,
}

pub enum Body {
    Code {
        first: usize,
        focus: Option<usize>,
        lines: Vec<CodeLine>,
        lang: &'static syntax::Lang,
    },
    Entries {
        items: Vec<(String, bool)>,
        more: usize,
    },
    Image(Thumb),
    /// Un aviso en lugar del contenido («Fichero vacío»).
    Note(String),
    /// Sin miniatura: el icono de fichero.
    Icon,
}

pub struct CodeLine {
    pub text: String,
    /// Segmentos `(fin, tipo)` de `syntax::highlight`.
    pub spans: Vec<(u32, Tok)>,
}

impl Preview {
    fn bytes(&self) -> usize {
        match &self.body {
            Body::Image(t) => t.rgba.len(),
            _ => 0,
        }
    }
}

/// Lee lo que enseña la tarjeta. Puede tardar: se llama desde otro hilo.
pub fn load(path: &Path, line_no: Option<usize>, thumb: (u32, u32)) -> Preview {
    static IDS: AtomicU64 = AtomicU64::new(1);
    let shown = normalize(path);
    let name = shown.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    let folder = shown.parent().map(tilde).unwrap_or_default();
    let md = std::fs::metadata(path).ok();
    let dir = md.as_ref().is_some_and(|m| m.is_dir());
    let mut meta: Vec<String> = Vec::new();

    let body = if dir {
        // Paquetes (.app, .prefPane…): su icono, como en el Finder.
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let bundle = (!ext.is_empty()).then(|| quicklook::icon(path, icon_side(thumb))).flatten();
        if let Some(t) = bundle {
            meta.push(kind_of(path, &ext));
            Body::Image(t)
        } else {
            meta.push(i18n::t(S::PeekFolder).into());
            match entries(path) {
                None => Body::Note(i18n::t(S::PeekUnreadable).into()),
                Some((items, total)) => {
                    meta.push(if total > DIR_COUNT {
                        i18n::tf(S::PeekItemsN, &[&format!("{DIR_COUNT}+")])
                    } else {
                        i18n::plural(total, S::PeekItem1, S::PeekItemsN)
                    });
                    if items.is_empty() {
                        Body::Note(i18n::t(S::PeekEmptyFolder).into())
                    } else {
                        let more = total.min(DIR_COUNT) - items.len();
                        Body::Entries { items, more }
                    }
                },
            }
        }
    } else {
        let len = md.as_ref().map_or(0, |m| m.len());
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let text = if PICTURES.contains(&ext.as_str()) || len == 0 { None } else { read_text(path, len) };
        let body = if len == 0 && md.is_some() {
            meta.push(kind_of(path, &ext));
            Body::Note(i18n::t(S::EmptyFile).into())
        } else if let Some((text, complete)) = text {
            let (body, total) = code(path, &text, complete, line_no);
            meta.push(lang_name(&ext).map(str::to_string).unwrap_or_else(|| kind_of(path, &ext)));
            if let Some(n) = total {
                meta.push(i18n::plural(n, S::Line1, S::LinesN));
            }
            body
        } else {
            meta.push(kind_of(path, &ext));
            // Sin miniatura (un .zip, un binario…): el icono que le pone el Finder.
            match quicklook::thumbnail(path, thumb.0, thumb.1).or_else(|| quicklook::icon(path, icon_side(thumb))) {
                Some(t) => Body::Image(t),
                None => Body::Icon,
            }
        };
        if md.is_some() {
            meta.push(size(len));
        }
        body
    };
    if let Some(t) = md.and_then(|m| m.modified().ok()) {
        meta.push(age(t));
    }
    Preview { id: IDS.fetch_add(1, Ordering::Relaxed), name, folder, meta: meta.join(" · "), dir, body }
}

/// Texto del fichero si lo es (sin NUL y en UTF-8). `true` si se ha leído entero.
fn read_text(path: &Path, len: u64) -> Option<(String, bool)> {
    use std::io::Read;
    let complete = len <= FULL_READ;
    let mut buf = Vec::new();
    let f = std::fs::File::open(path).ok()?;
    f.take(if complete { FULL_READ } else { HEAD_READ }).read_to_end(&mut buf).ok()?;
    if buf[..buf.len().min(8000)].contains(&0) {
        return None;
    }
    match String::from_utf8(buf) {
        Ok(s) => Some((s, complete)),
        Err(e) => {
            // Un carácter cortado al final de lo leído no lo hace binario.
            let valid = e.utf8_error().valid_up_to();
            let buf = e.into_bytes();
            (!complete && buf.len() - valid < 4).then(|| (String::from_utf8_lossy(&buf[..valid]).into_owned(), false))
        },
    }
}

/// Las líneas que se enseñan (alrededor de `focus` si lo hay) ya coloreadas, y cuántas tiene.
fn code(path: &Path, text: &str, complete: bool, focus: Option<usize>) -> (Body, Option<usize>) {
    let lang = syntax::detect(&path.to_string_lossy());
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    if !complete && lines.len() > 1 {
        lines.pop(); // la última puede estar a medias
    }
    let total = lines.len();
    let focus = focus.filter(|&n| n >= 1 && n <= total);
    let first = match focus {
        Some(n) => n.saturating_sub(CODE_LINES / 3).min(total.saturating_sub(CODE_LINES - 1)).max(1),
        None => 1,
    };
    let mut state = syntax::NORMAL;
    for l in &lines[..first - 1] {
        state = syntax::advance(lang, l, state);
    }
    // Sin la sangría que comparten todas: dentro de una función se perdería medio ancho.
    let window = &lines[first - 1..(first - 1 + CODE_LINES).min(total)];
    let indent = window
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| matches!(c, ' ' | '\t')).count())
        .min()
        .unwrap_or(0);
    let shown = window
        .iter()
        .map(|l| {
            let text: String = l.chars().skip(indent).take(LINE_CHARS).collect();
            let mut spans = Vec::new();
            state = syntax::highlight(lang, &text, state, &mut spans);
            CodeLine { text, spans }
        })
        .collect();
    (Body::Code { first, focus, lines: shown, lang }, complete.then_some(total))
}

/// Primeras entradas por nombre (las ocultas al final) y cuántas hay.
fn entries(path: &Path) -> Option<(Vec<(String, bool)>, usize)> {
    let mut all: Vec<(String, bool)> = Vec::new();
    let mut total = 0;
    for e in std::fs::read_dir(path).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".DS_Store" {
            continue;
        }
        total += 1;
        if total > DIR_COUNT {
            break;
        }
        let dir = e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()));
        all.push((name, dir));
    }
    crate::sort::by_cached_key(&mut all, |(n, _)| (n.starts_with('.'), n.to_lowercase()));
    all.truncate(DIR_ENTRIES);
    Some((all, total))
}

/// Tipo según macOS («Imagen PNG»); si no lo sabe, la extensión.
/// Lado del icono de un fichero sin miniatura: menor que una miniatura.
fn icon_side(thumb: (u32, u32)) -> u32 {
    thumb.0.min(thumb.1) / 2
}

/// Tipo del fichero: los habituales en el idioma de midterm («Imagen PNG»); el resto, como lo
/// nombra macOS; si no lo sabe, la extensión.
fn kind_of(path: &Path, ext: &str) -> String {
    let name = match ext {
        "jpg" => "JPEG".to_string(),
        "tif" => "TIFF".to_string(),
        "aif" => "AIFF".to_string(),
        e => e.to_uppercase(),
    };
    let kind = match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "avif" | "tif" | "tiff" | "bmp" | "ico"
        | "icns" | "svg" | "psd" => S::PeekImage,
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" => S::PeekVideo,
        "mp3" | "m4a" | "wav" | "aif" | "aiff" | "flac" | "ogg" => S::PeekAudio,
        "pdf" | "doc" | "docx" | "rtf" | "pages" | "key" | "numbers" | "xls" | "xlsx" | "ppt" | "pptx" => {
            S::PeekDocument
        },
        "ttf" | "otf" | "ttc" | "woff" | "woff2" => S::PeekFont,
        "zip" | "dmg" | "pkg" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => S::PeekArchive,
        "app" => return i18n::t(S::PeekApp).into(),
        _ => {
            return quicklook::kind(path).unwrap_or_else(|| {
                if ext.is_empty() {
                    i18n::t(S::PeekText).into()
                } else {
                    name
                }
            });
        },
    };
    i18n::tf(kind, &[&name])
}

pub(crate) fn lang_name(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "rs" => "Rust",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JSX",
        "json" | "jsonc" | "json5" => "JSON",
        "md" | "markdown" => "Markdown",
        "mdx" => "MDX",
        "py" | "pyi" => "Python",
        "go" => "Go",
        "rb" => "Ruby",
        "php" => "PHP",
        "lua" => "Lua",
        "sql" => "SQL",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" | "sass" => "Sass",
        "astro" => "Astro",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "xml" | "plist" => "XML",
        "swift" => "Swift",
        "kt" | "kts" => "Kotlin",
        "java" => "Java",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" => "C++",
        "cs" => "C#",
        "zig" => "Zig",
        "txt" | "log" => return None,
        _ => return None,
    })
}

/// Tamaño como el Finder: «812 bytes», «4,2 KB», «36 MB».
fn size(n: u64) -> String {
    if n < 1000 {
        return i18n::tf(S::PeekBytes, &[&n]);
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in ["KB", "MB", "GB", "TB"] {
        v /= 1000.0;
        unit = u;
        if v < 1000.0 {
            break;
        }
    }
    let num = if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") };
    let num = num.strip_suffix(".0").unwrap_or(&num).replace('.', i18n::t(S::DecimalPoint));
    format!("{num} {unit}")
}

fn age(t: SystemTime) -> String {
    let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    crate::history::ago(secs(SystemTime::now()), secs(t))
}

/// Quita los `.` y `..` de la ruta (sin resolver enlaces, para enseñar el nombre que se ve).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {},
            Component::ParentDir => {
                out.pop();
            },
            c => out.push(c),
        }
    }
    out
}

fn tilde(p: &Path) -> String {
    let home = crate::config::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// `cd` a la carpeta `dir`, escrita como se escribiría a mano: relativa a `cwd` si está dentro,
/// con `~` si está en la carpeta personal y entre comillas si hace falta. `None` si ya se está ahí.
#[cfg(unix)]
pub fn cd_command(dir: &Path, cwd: Option<&Path>) -> Option<String> {
    let dir = normalize(dir);
    if dir.to_string_lossy().contains(char::is_control) {
        return None;
    }
    let cwd = cwd.map(normalize);
    let home = crate::config::home_dir();
    let arg = match cwd.as_deref().and_then(|c| dir.strip_prefix(c).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => return None,
        Some(rel) => {
            let raw = rel.to_string_lossy();
            if raw.starts_with('-') {
                quote(&format!("./{raw}"))
            } else {
                quote(&raw)
            }
        },
        None => match dir.strip_prefix(&home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", quote(&rest.to_string_lossy())),
            Err(_) => quote(&dir.to_string_lossy()),
        },
    };
    Some(format!("cd {arg}"))
}

/// Entre comillas simples si lleva algo que la shell interpretaría.
#[cfg(unix)]
fn quote(s: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "._-/+@%,:=".contains(c);
    if !s.is_empty() && s.chars().all(safe) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// ⌘ clic: muestra la ruta en el Finder; con ⌥, la abre con su app. Lo que al abrirse se
/// ejecutaría (ver `launches`) solo se muestra: el texto de la salida lo elige quien la escribe.
pub fn reveal(path: &Path, open: bool) {
    if open && !launches(path) {
        platform::open(&path.to_string_lossy());
    } else {
        platform::reveal(path);
    }
}

/// Abrirla con su app lanzaría o ejecutaría algo: una app o un paquete (`.app`, `.pkg`…), un
/// guion que el sistema pasa al Terminal (`.command`, `.tool`, `.terminal`), un ejecutable (el
/// Finder lo abre en el Terminal) o una referencia que abre otra cosa (`.webloc`, `.desktop`…).
pub fn launches(path: &Path) -> bool {
    let check_windows = {
        #[cfg(windows)]
        {
            true
        }
        #[cfg(target_os = "linux")]
        {
            platform::is_wsl()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            false
        }
    };
    if launches_path(path, check_windows) {
        return true;
    }
    // Comprobar también el destino real de enlaces simbólicos (un symlink `notas.txt -> evil.app`
    // o `-> evil.desktop` / `evil.bat` no debe esquivar la comprobación por su nombre).
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let Ok(real) = std::fs::canonicalize(path) else {
                return true;
            };
            if launches_path(&real, check_windows) {
                return true;
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    false
}

fn launches_path(path: &Path, check_windows: bool) -> bool {
    // También los ejecutables y accesos directos de Windows: fuera de él los abren Wine, CrossOver
    // o el navegador.
    const EXT: [&str; 75] = [
        "app",
        "command",
        "tool",
        "terminal",
        "pkg",
        "mpkg",
        "jar",
        "workflow",
        "action",
        "prefpane",
        "saver",
        "fileloc",
        "webloc",
        "inetloc",
        "mobileconfig",
        "shortcut",
        "desktop",
        "appimage",
        "scptd",
        "dmg",
        "iso",
        "sparsebundle",
        "appex",
        "qlgenerator",
        "service",
        "sh",
        "bash",
        "zsh",
        "sparseimage",
        "img",
        "configprofile",
        "wflow",
        "term",
        "afploc",
        "ftploc",
        "vncloc",
        "exe",
        "cmd",
        "bat",
        "vbs",
        "vbe",
        "msi",
        "msp",
        "msix",
        "msixbundle",
        "msu",
        "lnk",
        "url",
        "hta",
        "jse",
        "wsf",
        "wsh",
        "scr",
        "pif",
        "cpl",
        "reg",
        "msc",
        "scf",
        "sct",
        "shb",
        "shs",
        "diagcab",
        "rdp",
        "jnlp",
        "application",
        "appref-ms",
        "appinstaller",
        "appx",
        "appxbundle",
        "settingcontent-ms",
        "search-ms",
        "searchconnector-ms",
        "library-ms",
        "themepack",
        "xll",
    ];
    // Lo que fuera de Windows es un documento o código corriente, y se abre con su editor. `com`,
    // porque una carpeta se puede llamar como un dominio.
    const WIN_EXT: [&str; 14] = [
        "com",
        "ps1",
        "psm1",
        "psd1",
        "vb",
        "js",
        "inf",
        "vhd",
        "vhdx",
        "chm",
        "theme",
        "xlam",
        "docm",
        "xlsm",
    ];
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let normalized = if check_windows { name.trim_end_matches(['.', ' ']) } else { name };
    if check_windows && normalized != name {
        // Un sufijo de punto o espacio final en Windows/WSL se normaliza en Win32 y puede
        // ocultar una extensión ejecutable (`evil.exe.`, `evil.bat `).
        return true;
    }
    let ext = Path::new(normalized).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if check_windows && ext.as_deref().is_some_and(|e| WIN_EXT.contains(&e)) {
        return true;
    }
    ext.as_deref().is_some_and(|e| EXT.contains(&e))
}

// ───────────────────────── Estado ─────────────────────────

/// Ruta bajo el ratón.
pub struct Hover {
    pub pane: usize,
    pub hit: PathHit,
    /// Donde estaba el ratón al abrirse la tarjeta, que sale a su lado.
    pub mouse: (f32, f32),
    show_at: Instant,
    req: Option<u64>,
}

#[derive(Clone, PartialEq)]
pub struct Key {
    path: PathBuf,
    line: Option<usize>,
    stamp: Option<(SystemTime, u64)>,
    thumb: (u32, u32),
}

impl Key {
    fn of(path: &Path, line: Option<usize>, thumb: (u32, u32)) -> Key {
        let stamp = std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        Key { path: path.to_path_buf(), line, stamp, thumb }
    }
}

/// Vista previa cargada en otro hilo.
pub struct Loaded {
    req: u64,
    key: Key,
    preview: Preview,
}

#[derive(Default)]
pub struct Peeker {
    pub hover: Option<Hover>,
    /// Vista previa de `hover`, cuando ya está cargada.
    pub shown: Option<Arc<Preview>>,
    cache: VecDeque<(Key, Arc<Preview>)>,
}

/// Número de cada petición, único entre todas las ventanas: la respuesta llega a la que la pidió.
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Peeker {
    /// Ruta bajo el ratón (o ninguna). Devuelve true si hay que repintar.
    pub fn set(&mut self, pane: usize, hit: Option<PathHit>, mouse: (f32, f32)) -> bool {
        let Some(hit) = hit else { return self.clear() };
        if let Some(h) = self.hover.as_mut().filter(|h| h.pane == pane && h.hit == hit) {
            if self.shown.is_none() {
                h.mouse = mouse;
            }
            return false;
        }
        self.hover = Some(Hover { pane, hit, mouse, show_at: Instant::now() + DELAY, req: None });
        self.shown = None;
        true
    }

    /// Cierra la tarjeta. Devuelve true si había algo que quitar.
    pub fn clear(&mut self) -> bool {
        self.shown = None;
        self.hover.take().is_some()
    }

    pub fn on(&self, pane: usize) -> Option<&Hover> {
        self.hover.as_ref().filter(|h| h.pane == pane)
    }

    /// Cuándo hay que pedir la vista previa, si aún no se ha pedido.
    pub fn due(&self) -> Option<Instant> {
        self.hover.as_ref().filter(|h| h.req.is_none()).map(|h| h.show_at)
    }

    /// Pide la vista previa: de la caché o leyéndola en otro hilo. True si ya está para dibujar.
    pub fn start(&mut self, proxy: &EventLoopProxy<UserEvent>, thumb: (u32, u32)) -> bool {
        let Some(h) = self.hover.as_mut().filter(|h| h.req.is_none()) else { return false };
        let req = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        h.req = Some(req);
        let key = Key::of(&h.hit.path, h.hit.line_no, thumb);
        if let Some((_, p)) = self.cache.iter().find(|(k, _)| *k == key) {
            self.shown = Some(p.clone());
            return true;
        }
        let (path, line, proxy) = (h.hit.path.clone(), h.hit.line_no, proxy.clone());
        std::thread::spawn(move || {
            let preview = load(&path, line, thumb);
            let _ = proxy.send_event(UserEvent::Peek(Box::new(Loaded { req, key, preview })));
        });
        false
    }

    /// La vista previa es la que espera esta ventana.
    pub fn expects(&self, l: &Loaded) -> bool {
        self.hover.as_ref().is_some_and(|h| h.req == Some(l.req))
    }

    /// Llega una vista previa. True si es la de la ruta bajo el ratón (hay que repintar).
    pub fn loaded(&mut self, l: Loaded) -> bool {
        let p = Arc::new(l.preview);
        self.cache.retain(|(k, _)| *k != l.key);
        self.cache.push_back((l.key, p.clone()));
        while self.cache.len() > CACHE || self.cache.iter().map(|(_, p)| p.bytes()).sum::<usize>() > CACHE_BYTES {
            self.cache.pop_front();
        }
        let current = self.hover.as_ref().is_some_and(|h| h.req == Some(l.req));
        if current {
            self.shown = Some(p);
        }
        current
    }
}

// ───────────────────────── Dibujo ─────────────────────────

/// Subraya la ruta. `origin`: esquina de la rejilla del panel (ver `draw::grid_origin`);
/// `offset`: desplazamiento del historial.
pub fn draw_underline(ctx: &mut Ctx, hit: &PathHit, origin: (f32, f32), offset: i32, rows: usize) {
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let (ox, oy) = origin;
    let h = ctx.fonts.underline_h.max(1.0);
    for r in &hit.runs {
        let row = r.line + offset;
        if row < 0 || row as usize >= rows {
            continue;
        }
        let y = oy + row as f32 * ch + ctx.fonts.underline_y;
        let w = (r.end + 1 - r.start) as f32 * cw;
        ctx.frame.rect(L_DECOR, ox + r.start as f32 * cw, y, w, h, ctx.theme.accent);
    }
}

/// Ancho en columnas de una línea con los tabuladores expandidos.
fn columns(text: &str) -> usize {
    text.chars().fold(0, |col, c| col + if c == '\t' { TAB - col % TAB } else { c.width().unwrap_or(0) })
}

/// La tarjeta, junto al ratón: encima de la fila de la ruta si cabe y si no debajo.
/// `row`: arriba y abajo de esa fila, en píxeles; `area`: donde puede ir.
pub fn draw_card(ctx: &mut Ctx, p: &Preview, mouse: (f32, f32), row: (f32, f32), area: Rect) {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let line = s.round().max(1.0);
    let pad = (12.0 * s).round();
    let gap = (6.0 * s).round();
    let margin = (8.0 * s).round();
    let head_row = (ch * 1.25).round();
    let heads = if p.folder.is_empty() { 2.0 } else { 3.0 };
    let body_pad = (8.0 * s).round();
    let chrome = 2.0 * line + pad + heads * head_row + body_pad + line + body_pad + pad * 0.5;

    let max_w = (area.w - 2.0 * margin).min(88.0 * cw).max(10.0 * cw);
    let min_w = (40.0 * cw).min(max_w);
    let above = row.0 - gap - (area.y + margin);
    let below = area.y + area.h - margin - (row.1 + gap);
    let room = (above.max(below) - chrome).max(ch);
    let entry_h = (ch * 1.25).round();

    // Tamaño del contenido: (ancho, alto) y, en el código, la primera fila que se ve y cuántas.
    let mut code_win = (0, 0);
    let mut image = (0.0, 0.0);
    let (body_w, body_h) = match &p.body {
        Body::Code { first, focus, lines, .. } => {
            let fit = ((room / ch).floor() as usize).clamp(1, lines.len().max(1));
            // Si no caben todas, que se vea la línea de `:42`.
            let skip = focus.map_or(0, |f| (f - first).saturating_sub(fit / 3)).min(lines.len() - fit.min(lines.len()));
            code_win = (skip, fit.min(lines.len()));
            let digits = (first + lines.len()).to_string().len();
            let widest = lines.iter().map(|l| columns(&l.text)).max().unwrap_or(0).min(84);
            ((digits + 3 + widest) as f32 * cw, code_win.1 as f32 * ch)
        },
        Body::Entries { items, more } => {
            let rows = items.len() + (*more > 0) as usize;
            let fit = ((room / entry_h).floor() as usize).clamp(1, rows.max(1));
            let widest = items.iter().map(|(n, _)| ctx.text_width_in(n, font::UI)).fold(0.0, f32::max);
            (widest + 4.0 * cw, fit as f32 * entry_h)
        },
        Body::Image(t) => {
            let k = ((max_w - 2.0 * pad) / t.w as f32).min(room / t.h as f32).min(1.0);
            image = ((t.w as f32 * k).round(), (t.h as f32 * k).round());
            image
        },
        Body::Note(_) => (0.0, ch),
        Body::Icon => (0.0, (48.0 * s).round().min(room)),
    };
    let bold = font::UI | font::BOLD;
    let head_w = ctx.text_width_in(&p.name, bold).max(ctx.text_width(&p.meta)) + 4.0 * cw;
    let w = (body_w.max(head_w) + 2.0 * pad).clamp(min_w, max_w).round();
    let h = (chrome + body_h).round();
    let y = if h <= above || above >= below { row.0 - gap - h } else { row.1 + gap };
    let y = y.min(area.y + area.h - margin - h).max(area.y + margin).round();
    let x = mouse.0.min(area.x + area.w - margin - w).max(area.x + margin).round();
    let card = Rect::new(x, y, w, h);

    // Sombra, borde y fondo.
    let radius = (10.0 * s).round();
    let shadow = if theme.dark { 0.28 } else { 0.10 };
    for (i, a) in [(3.0, 0.25), (2.0, 0.45), (1.0, 0.7)] {
        let e = (i * 3.0 * s).round();
        let r = Rect::new(card.x - e, card.y - e + 2.0 * s, card.w + 2.0 * e, card.h + 2.0 * e);
        ctx.rounded(L_TOP, r, radius + e, Color([0.0, 0.0, 0.0, shadow * a / 3.0]));
    }
    let base = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    let bg = Color([base.0[0], base.0[1], base.0[2], 1.0]);
    ctx.rounded(L_TOP, card, radius, theme.border);
    ctx.rounded(L_TOP, Rect::new(x + line, y + line, w - 2.0 * line, h - 2.0 * line), radius - line, bg);

    // Cabecera: icono y nombre, tipo y tamaño, carpeta.
    let left = x + pad;
    let chars_fit = |from: f32| (((x + w - pad - from) / cw).floor().max(1.0)) as usize;
    let mut ty = y + line + pad;
    let icon_px = (ch * 0.95).round() as u32;
    let icon = if p.dir { Icon::Folder } else { Icon::File };
    if let Some(g) = ctx.renderer.icon(icon, icon_px) {
        let iy = (ty + (ch - icon_px as f32) / 2.0).round();
        ctx.frame.glyph(L_TOP, &g, left, iy, if p.dir { theme.accent } else { theme.muted });
    }
    let nx = left + icon_px as f32 + (0.6 * cw).round();
    let dy = ((ch - ctx.fonts.cell(font::UI).h) / 2.0).round();
    ctx.text(L_TOP, nx, ty + dy, &ctx.fit(&p.name, x + w - pad - nx, bold), theme.fg, bold);
    ty += head_row;
    ctx.text(L_TOP, left, ty, &truncate(&p.meta, chars_fit(left)), theme.muted, font::REGULAR);
    if !p.folder.is_empty() {
        ty += head_row;
        let faint = theme.muted.mix(bg, 0.35);
        ctx.text(L_TOP, left, ty + dy, &ctx.fit_tail(&p.folder, x + w - pad - left, font::UI), faint, font::UI);
    }
    ty += head_row + body_pad - (head_row - ch);
    ctx.rect(L_TOP, Rect::new(x + line, ty, w - 2.0 * line, line), theme.border);
    let by = ty + line + body_pad;
    let clip = x + w - pad;

    match &p.body {
        Body::Code { first, focus, lines, lang } => {
            let digits = (first + lines.len()).to_string().len();
            let gutter = left + digits as f32 * cw;
            let code_x = gutter + 2.0 * cw;
            let faint = theme.muted.mix(bg, 0.3);
            // Modo directo: un .env o una clave privada se ven con sus valores tapados.
            let secret = if ctx.redact {
                let chars: Vec<Vec<char>> = lines.iter().map(|l| l.text.chars().collect()).collect();
                let refs: Vec<&[char]> = chars.iter().map(Vec::as_slice).collect();
                crate::redact::find_file(&refs, &p.name)
            } else {
                Vec::new()
            };
            for (i, l) in lines.iter().skip(code_win.0).take(code_win.1).enumerate() {
                let hide = secret.get(code_win.0 + i).map_or(&[][..], Vec::as_slice);
                let n = first + code_win.0 + i;
                let ly = by + i as f32 * ch;
                let lit = Some(n) == *focus;
                if lit {
                    let r = Rect::new(x + line, ly, w - 2.0 * line, ch);
                    ctx.rect(L_TOP, r, theme.accent.alpha(0.16));
                }
                let num = n.to_string();
                ctx.text(
                    L_TOP,
                    gutter - ctx.text_width(&num),
                    ly,
                    &num,
                    if lit { theme.fg } else { faint },
                    font::REGULAR,
                );
                let mut col = 0usize;
                let mut si = 0;
                for (ci, (bi, c)) in l.text.char_indices().enumerate() {
                    while si < l.spans.len() && bi as u32 >= l.spans[si].0 {
                        si += 1;
                    }
                    let cols = if c == '\t' { TAB - col % TAB } else { c.width().unwrap_or(0) };
                    let cx = code_x + col as f32 * cw;
                    if cx + cols as f32 * cw > clip {
                        ctx.text(L_TOP, (clip - cw).max(code_x), ly, "…", theme.muted, font::REGULAR);
                        break;
                    }
                    if c != ' ' && c != '\t' && cols > 0 {
                        let tok = l.spans.get(si).map_or(Tok::Plain, |s| s.1);
                        let (color, style) = syntax::paint(lang, tok, theme.dark);
                        // Tapado, del mismo color: los del resaltado dirían qué forma tiene.
                        let (c, color) = if crate::redact::hides(hide, ci) { ('•', theme.muted) } else { (c, color) };
                        ctx.glyph(L_TOP, c, style, cx, ly, color);
                    }
                    col += cols;
                }
            }
        },
        Body::Entries { items, more } => {
            let rows = (body_h / entry_h).round() as usize;
            let shown =
                if *more > 0 || rows < items.len() { rows.saturating_sub(1).min(items.len()) } else { items.len() };
            let icon_px = (ch * 0.8).round() as u32;
            for (i, (name, dir)) in items.iter().take(shown).enumerate() {
                let ly = (by + i as f32 * entry_h + (entry_h - ch) / 2.0).round();
                let icon = if *dir { Icon::Folder } else { Icon::File };
                if let Some(g) = ctx.renderer.icon(icon, icon_px) {
                    let iy = (ly + (ch - icon_px as f32) / 2.0).round();
                    ctx.frame.glyph(L_TOP, &g, left, iy, if *dir { theme.accent } else { theme.muted });
                }
                let tx = left + 2.0 * cw;
                let color = if name.starts_with('.') { theme.muted } else { theme.fg };
                ctx.text(L_TOP, tx, ly + dy, &ctx.fit(name, clip - tx, font::UI), color, font::UI);
            }
            let hidden = more + items.len() - shown;
            if hidden > 0 {
                let ly = (by + shown as f32 * entry_h + (entry_h - ch) / 2.0).round();
                ctx.text(L_TOP, left + 2.0 * cw, ly, &i18n::tf(S::PeekMore, &[&hidden]), theme.muted, font::REGULAR);
            }
        },
        Body::Image(t) => {
            ctx.renderer.set_image(p.id, t.w, t.h, &t.rgba);
            let ix = (x + (w - image.0) / 2.0).round();
            ctx.frame.image(L_TOP, ix, by, image.0, image.1, 1.0);
        },
        Body::Note(text) => {
            ctx.text(L_TOP, left, by, &truncate(text, chars_fit(left)), theme.muted, font::REGULAR);
        },
        Body::Icon => {
            let px = body_h.round() as u32;
            if let Some(g) = ctx.renderer.icon(Icon::File, px) {
                ctx.frame.glyph(L_TOP, &g, (x + (w - px as f32) / 2.0).round(), by, theme.muted);
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{term_config, Dims};

    #[test]
    fn what_would_run_is_only_shown() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("midterm-launches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (doc, script) = (dir.join("notes.txt"), dir.join(if cfg!(windows) { "build.cmd" } else { "build" }));
        std::fs::write(&doc, "x").unwrap();
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!launches(&doc) && !launches(&dir));
        assert!(launches(&script));
        for name in ["Evil.APP", "run.command", "x.terminal", "a.webloc", "b.desktop", "x.dmg", "x.sh"] {
            assert!(launches(&dir.join(name)), "{name}");
        }
        // Lo de Windows también lanza algo en los demás (Wine, CrossOver, el navegador), y los
        // enlaces del Finder abren una conexión. El código y las carpetas corrientes, no.
        for name in ["setup.EXE", "x.msi", "x.bat", "x.lnk", "web.url", "x.jnlp", "x.rdp", "a.vncloc", "a.afploc", "a.term"] {
            for windows in [false, true] {
                assert!(launches_path(Path::new(name), windows), "{name}");
            }
        }
        for name in ["app.js", "midu.dev", "example.com", "Get-It.ps1", "form.vb", "ubuntu.theme", "Makefile", "a.exe.txt"] {
            assert!(!launches_path(Path::new(name), false), "{name}");
        }
        // Un symlink con nombre inocente apuntando a una .app sigue bloqueado.
        #[cfg(unix)]
        {
            let target = dir.join("Hidden.app");
            std::fs::create_dir_all(&target).unwrap();
            let link = dir.join("readme.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(launches(&link));
        }
        // Extensiones de Windows y sufijos de punto/espacio final (usados en Windows y WSL2).
        assert!(launches_path(Path::new("evil.bat"), true));
        assert!(launches_path(Path::new("evil.exe."), true));
        assert!(launches_path(Path::new("evil.cmd "), true));
        assert!(launches_path(Path::new("drop.settingcontent-ms"), true));
        assert!(!launches_path(Path::new("notes.txt"), true));
        let _ = std::fs::remove_dir_all(&dir);
    }
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};

    fn term(text: &str, cols: usize) -> Term<VoidListener> {
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows: 6 }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, text.replace('\n', "\r\n").as_bytes());
        t
    }

    fn at(t: &Term<VoidListener>, line: i32, col: usize, cwd: &Path) -> Option<PathHit> {
        path_at(t, Point::new(Line(line), Column(col)), &[cwd.to_path_buf()])
    }

    #[test]
    #[cfg(unix)]
    fn cd_command_writes_the_shortest_path() {
        let home = crate::config::home_dir();
        let cwd = home.join("Dev/midterm");
        let cd = |p: PathBuf| cd_command(&p, Some(&cwd));
        assert_eq!(cd(cwd.join("src")).as_deref(), Some("cd src"));
        assert_eq!(cd(cwd.join("./src/../assets")).as_deref(), Some("cd assets"));
        assert_eq!(cd(cwd.join("Mis cosas")).as_deref(), Some("cd 'Mis cosas'"));
        assert_eq!(cd(cwd.join("-raro")).as_deref(), Some("cd ./-raro"));
        assert_eq!(cd(cwd.join("-raro con espacio")).as_deref(), Some("cd './-raro con espacio'"));
        assert_eq!(cd(cwd.join("bad\r\ncmd")), None);
        assert_eq!(file_url("file:///tmp/a%0db"), None);
        assert_eq!(cd(cwd.join("it's")).as_deref(), Some("cd 'it'\\''s'"));
        assert_eq!(cd(home.join("Library/Application Support")).as_deref(), Some("cd ~/'Library/Application Support'"));
        assert_eq!(cd(home.clone()).as_deref(), Some("cd ~"));
        assert_eq!(cd("/usr/local".into()).as_deref(), Some("cd /usr/local"));
        assert_eq!(cd(cwd.clone()), None, "ya estás ahí");
    }

    #[test]
    fn finds_paths_in_output() {
        let dir = std::env::temp_dir().join(format!("midterm-peek-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("Screen Studio Projects")).unwrap();
        std::fs::write(dir.join("src/app.rs"), "fn main() {}\n").unwrap();

        // Columnas de `ls`: un nombre con espacios entre otros separados por dos o más.
        let t = term("Applications  Screen Studio Projects  src\n", 60);
        let hit = at(&t, 0, 23, &dir).unwrap();
        assert_eq!(hit.path, dir.join("Screen Studio Projects"));
        assert_eq!(hit.runs, vec![Run { line: 0, start: 14, end: 35 }]);
        assert_eq!(at(&t, 0, 39, &dir).unwrap().path, dir.join("src"));
        assert!(at(&t, 0, 3, &dir).is_none(), "no existe");
        assert!(at(&t, 0, 12, &dir).is_none(), "espacio");

        // ruta:línea:columna de un compilador, entre comillas o con puntuación.
        let t = term("--> src/app.rs:12:5\nsee `src/app.rs`. ok\n", 60);
        let hit = at(&t, 0, 6, &dir).unwrap();
        assert_eq!((hit.path.clone(), hit.line_no), (dir.join("src/app.rs"), Some(12)));
        assert_eq!(hit.runs, vec![Run { line: 0, start: 4, end: 18 }]);
        let hit = at(&t, 1, 8, &dir).unwrap();
        assert_eq!(hit.runs, vec![Run { line: 1, start: 5, end: 14 }]);
        assert!(at(&t, 1, 16, &dir).is_none(), "la puntuación de detrás no es ruta");

        // El destino local del OSC 8 manda aunque el texto diga otra cosa.
        let path = dir.join("Screen Studio Projects/main.TS");
        std::fs::write(&path, "let answer = 42;").unwrap();
        let uri_path = path.to_string_lossy().replace(' ', "%20");
        #[cfg(windows)]
        let uri_path = format!("/{}", uri_path.replace('\\', "/"));
        let uri = format!("file://localhost{uri_path}#L42");
        let osc = |uri: &str| term(&format!("\x1b]8;;{uri}\x07ver código\x1b]8;;\x07"), 30);
        let linked = at(&osc(&uri), 0, 4, &dir).unwrap();
        assert_eq!((linked.path, linked.line_no), (path, Some(42)));
        assert!(at(&osc(&uri.replace("localhost", "remote.invalid")), 0, 4, &dir).is_none());
        let bare = uri.replace("localhost", "");
        assert_eq!(at(&osc(&bare), 0, 4, &dir).map(|h| h.line_no), Some(Some(42)));
        assert!(at(&osc(&uri.replace("%20", " ")), 0, 4, &dir).is_none(), "sin escapar no es una URL");
        assert_eq!(percent_decode("a%20b%C3%B1").as_deref(), Some("a bñ"));
        assert_eq!(file_url("smb://é/x"), None);
        #[cfg(unix)]
        assert_eq!(file_url("FILE:///"), Some((PathBuf::from("/"), None)));
        #[cfg(windows)]
        {
            assert_eq!(file_url("file:////remote.invalid/share"), None);
            assert_eq!(file_url("file:///%5C%5Cremote.invalid/share"), None);
            assert_eq!(file_url("file:///C:/x:ads"), None);
            let line = format!("{}:32:5", dir.join("src/app.rs").display());
            let hit = at(&term(&line, 200), 0, 3, &dir).unwrap();
            assert_eq!((hit.path, hit.line_no), (dir.join("src/app.rs"), Some(32)));
        }
        assert_eq!(percent_decode("a%2"), None);

        // Partida por el ajuste de línea.
        let long = format!("{}/src/app.rs", dir.display());
        let t = term(&format!("x {long}\n"), 20);
        let hit = at(&t, 1, 2, &dir).unwrap();
        assert_eq!(hit.path, PathBuf::from(&long));
        assert_eq!(hit.runs.first().map(|r| (r.line, r.start)), Some((0, 2)));
        assert!(hit.runs.len() >= 2);

        // `ls src`: nombres relativos a la carpeta que recibe el comando.
        let t = term("app.rs\n", 20);
        assert!(at(&t, 0, 1, &dir).is_none());
        let b = bases(Some(dir.clone()), Some("cd x && ls -la src"));
        assert_eq!(b, vec![dir.clone(), dir.join("src")]);
        assert_eq!(path_at(&t, Point::new(Line(0), Column(1)), &b).unwrap().path, dir.join("src/app.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_code_and_folders() {
        let dir = std::env::temp_dir().join(format!("midterm-peek-load-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let src: String = (1..=50).map(|i| format!("let a{i} = {i};\n")).collect();
        std::fs::write(dir.join("main.js"), &src).unwrap();
        std::fs::write(dir.join("empty.txt"), "").unwrap();

        let p = load(&dir.join("main.js"), Some(30), (100, 100));
        let Body::Code { first, focus, lines, .. } = &p.body else { panic!("código") };
        assert_eq!((*focus, lines.len()), (Some(30), CODE_LINES));
        assert!(*first <= 30 && first + lines.len() > 30);
        assert_eq!(lines[30 - first].text, "let a30 = 30;");

        // La sangría común se quita; la relativa se queda.
        std::fs::write(dir.join("deep.rs"), "fn a() {\n        if x {\n            y();\n        }\n}\n").unwrap();
        let q = load(&dir.join("deep.rs"), Some(3), (100, 100));
        let Body::Code { lines, .. } = &q.body else { panic!("código") };
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["fn a() {", "        if x {", "            y();", "        }", "}"]
        );
        assert!(p.meta.starts_with("JavaScript · 50 lines"), "{}", p.meta);

        let p = load(&dir, None, (100, 100));
        let Body::Entries { items, more } = &p.body else { panic!("carpeta") };
        assert_eq!(
            items.iter().map(|(n, d)| (n.as_str(), *d)).collect::<Vec<_>>(),
            [("deep.rs", false), ("empty.txt", false), ("main.js", false), ("sub", true)]
        );
        assert_eq!(*more, 0);
        assert!(matches!(load(&dir.join("empty.txt"), None, (100, 100)).body, Body::Note(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes() {
        assert_eq!(size(812), "812 bytes");
        assert_eq!(size(4_200), "4.2 KB");
        assert_eq!(size(36_000_000), "36 MB");
        assert_eq!(size(123_456_789), "123 MB");
    }
}
