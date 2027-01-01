//! Direcciones web en la salida de los terminales (`http://localhost:5173`, el enlace de un PR…).
//!
//! Se buscan en las filas que se ven, también las partidas por el ajuste de línea y los enlaces
//! OSC 8. Al pasar el ratón se subrayan y un clic las abre en el navegador del sistema. A su
//! derecha van dos botones: abrirla en el navegador de midterm o en el del sistema. Con sitio
//! libre a la derecha (lo normal en `Local: http://localhost:3000`) se ven siempre; sin él, o en
//! la pantalla alternativa, salen al pasar el ratón por la dirección, encima de lo que haya.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Flags, Hyperlink};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::Term;

use crate::draw::Ctx;
use crate::i18n::{self, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::pane::{Pane, Shared};
use crate::renderer::{L_DECOR, L_PANE_UI};

/// Filas unidas por el ajuste de línea que se miran como mucho para una dirección partida.
const MAX_WRAP_ROWS: i32 = 16;

/// Tramo de la dirección en una fila de la rejilla (columnas `start..=end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub line: i32,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Url {
    pub uri: String,
    /// Una por fila: nunca vacío.
    pub runs: Vec<Run>,
    /// A la derecha de su última fila hay celdas libres para los botones.
    pub room: bool,
}

impl Url {
    fn last(&self) -> Run {
        self.runs[self.runs.len() - 1]
    }

    /// La misma dirección en el mismo sitio (el sitio libre puede haber cambiado).
    fn same(&self, other: &Url) -> bool {
        self.uri == other.uri && self.runs == other.runs
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Abrirla en el navegador de midterm.
    Inside,
    /// Abrirla en el navegador del sistema.
    Outside,
}

/// La dirección bajo el ratón y, si está encima de uno, el botón (con su sitio en la ventana).
#[derive(Clone, Debug, PartialEq)]
pub struct Hover {
    pub pane: usize,
    pub url: Url,
    pub button: Option<(Button, Rect)>,
}

impl Hover {
    /// El botón bajo el ratón y qué hace (para su etiqueta).
    pub fn tip(&self) -> Option<(Rect, &'static str)> {
        let (b, r) = self.button?;
        let label = match b {
            Button::Inside => i18n::t(S::UrlOpenInside),
            Button::Outside => i18n::t(S::UrlOpenOutside),
        };
        Some((r, label))
    }
}

// ───────────────────────── Direcciones en la rejilla ─────────────────────────

struct Spot {
    c: char,
    line: i32,
    start: usize,
    end: usize,
    /// Índice del enlace OSC 8 web de la celda.
    link: Option<usize>,
}

fn safe_uri_chars(uri: &str) -> bool {
    !uri.is_empty() && uri.chars().all(|c| !c.is_whitespace() && !c.is_control() && !"\"'<>`{}|^\\".contains(c))
}

fn web(uri: &str) -> bool {
    let lower = |n: usize| uri.get(..n).map(str::to_ascii_lowercase);
    safe_uri_chars(uri)
        && ((uri.len() > 7 && lower(7).as_deref() == Some("http://"))
            || (uri.len() > 8 && lower(8).as_deref() == Some("https://")))
}

/// Las direcciones con algún tramo entre las filas `top` y `bottom` (de la rejilla: 0 es la de
/// arriba de la pantalla, las del historial son negativas). `need`: celdas libres que necesitan
/// los botones a la derecha.
pub fn find<T>(term: &Term<T>, top: i32, bottom: i32, need: usize) -> Vec<Url> {
    let cols = term.columns();
    let (first, last) = (term.topmost_line().0, term.bottommost_line().0);
    let (top, bottom) = (top.max(first), bottom.min(last));
    let mut out = Vec::new();
    if cols == 0 || top > bottom {
        return out;
    }
    let grid = term.grid();
    let wraps = |l: i32| grid[Line(l)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut l = top;
    while l > first && top - l < MAX_WRAP_ROWS && wraps(l - 1) {
        l -= 1;
    }
    let mut spots = Vec::new();
    let mut links: Vec<Hyperlink> = Vec::new();
    // El de la celda anterior y su sitio en `links` (ninguno si no es web): casi siempre es el
    // mismo, y mirar si una dirección vale es recorrerla entera.
    let mut seen: Option<(Hyperlink, Option<usize>)>;
    while l <= bottom {
        let start = l;
        let mut end = l;
        while end < last && end - start < MAX_WRAP_ROWS && wraps(end) {
            end += 1;
        }
        spots.clear();
        links.clear();
        seen = None;
        for line in start..=end {
            let row = &grid[Line(line)];
            for col in 0..cols {
                let cell = &row[Column(col)];
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                let link = cell.hyperlink().and_then(|h| {
                    if let Some((_, at)) = seen.as_ref().filter(|(s, _)| *s == h) {
                        return *at;
                    }
                    let at = links.iter().position(|x| *x == h).or_else(|| {
                        web(h.uri()).then(|| {
                            links.push(h.clone());
                            links.len() - 1
                        })
                    });
                    seen = Some((h, at));
                    at
                });
                let wide = cell.flags.contains(Flags::WIDE_CHAR) && col + 1 < cols;
                spots.push(Spot { c: cell.c, line, start: col, end: col + wide as usize, link });
            }
        }
        scan(&spots, &links, &mut out);
        l = end + 1;
    }
    out.retain(|u| u.runs.iter().any(|r| (top..=bottom).contains(&r.line)));
    for u in &mut out {
        let r = u.last();
        let row = &grid[Line(r.line)];
        u.room = r.end + need < cols
            && (r.end + 1..=r.end + need).all(|c| {
                let cell = &row[Column(c)];
                matches!(cell.c, ' ' | '\0' | '\t') && cell.hyperlink().is_none()
            });
    }
    out
}

/// Caracteres que siguen una dirección escrita sin comillas.
fn url_char(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_graphic() && !"\"'<>`|{}^\\".contains(c)
    } else {
        c.is_alphanumeric()
    }
}

fn scan(spots: &[Spot], links: &[Hyperlink], out: &mut Vec<Url>) {
    let n = spots.len();
    let mut i = 0;
    while i < n {
        if let Some(k) = spots[i].link {
            let mut j = i;
            while j + 1 < n && spots[j + 1].link == Some(k) {
                j += 1;
            }
            out.push(Url { uri: links[k].uri().to_string(), runs: runs(&spots[i..=j]), room: false });
            i = j + 1;
            continue;
        }
        let Some(scheme) = scheme_at(spots, i) else {
            i += 1;
            continue;
        };
        let body = i + scheme;
        let mut j = body;
        let mut depth = 0u32;
        while j < n && spots[j].link.is_none() {
            match spots[j].c {
                '(' | '[' => depth += 1,
                ')' | ']' if depth == 0 => break,
                ')' | ']' => depth -= 1,
                c if !url_char(c) => break,
                _ => {},
            }
            j += 1;
        }
        while j > body && ".,;:!?*".contains(spots[j - 1].c) {
            j -= 1;
        }
        if j > body && (spots[body].c.is_alphanumeric() || spots[body].c == '[') {
            let uri: String = spots[i..j].iter().map(|s| s.c).collect();
            out.push(Url { uri, runs: runs(&spots[i..j]), room: false });
            i = j;
        } else {
            i = body;
        }
    }
}

/// Largo de `http://` o `https://` si empieza en `i` (y no en medio de una palabra).
fn scheme_at(spots: &[Spot], i: usize) -> Option<usize> {
    if !matches!(spots[i].c, 'h' | 'H') || (i > 0 && spots[i - 1].c.is_alphanumeric()) {
        return None;
    }
    ["https://", "http://"].iter().find_map(|s| {
        s.chars()
            .enumerate()
            .all(|(k, c)| spots.get(i + k).is_some_and(|x| x.link.is_none() && x.c.to_ascii_lowercase() == c))
            .then_some(s.len())
    })
}

fn runs(spots: &[Spot]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for s in spots {
        match out.last_mut() {
            Some(r) if r.line == s.line => r.end = s.end,
            _ => out.push(Run { line: s.line, start: s.start, end: s.end }),
        }
    }
    out
}

/// La dirección es parte de lo que se está escribiendo en el prompt: ahí el clic mueve el cursor.
fn typing(s: &Shared, u: &Url) -> bool {
    if s.integration && !s.at_prompt {
        return false;
    }
    let cursor = s.term.grid().cursor.point.line.0;
    let current = s.blocks.back().map(|b| b.id).filter(|_| s.at_prompt);
    u.runs.iter().any(|r| {
        r.line == cursor || current.is_some_and(|id| crate::blocks::row_mark(&s.term, Line(r.line)) == Some(id))
    })
}

/// Una dirección que se puede dar al sistema (`open`, `xdg-open`) sin más: web o correo. El resto
/// de esquemas los decide quien la escribe (un enlace OSC 8, una página) y abren o ejecutan cosas:
/// `file:` lanza apps y guiones `.command`, `smb:` monta carpetas, `vscode:`… los de cada app.
pub fn safe_to_open(uri: &str) -> bool {
    safe_uri_chars(uri)
        && ["http://", "https://", "mailto:"]
            .iter()
            .any(|s| uri.len() > s.len() && uri.as_bytes()[..s.len()].eq_ignore_ascii_case(s.as_bytes()))
}

/// La dirección que se abre: `0.0.0.0` y `[::]` (un servidor que escucha en todas, como
/// `python -m http.server` o `uvicorn --host 0.0.0.0`) son esta máquina.
pub fn target(uri: &str) -> String {
    for scheme in ["http://", "https://"] {
        for any in ["0.0.0.0", "[::]"] {
            if let Some(rest) = uri.strip_prefix(scheme).and_then(|r| r.strip_prefix(any)) {
                if rest.is_empty() || rest.starts_with([':', '/', '?', '#']) {
                    return format!("{scheme}localhost{rest}");
                }
            }
        }
    }
    uri.to_string()
}

// ───────────────────────── Botones ─────────────────────────

struct Metrics {
    /// Hueco entre la dirección y el primer botón.
    lead: f32,
    side: f32,
    gap: f32,
}

fn metrics(cw: f32, ch: f32, scale: f32) -> Metrics {
    Metrics { lead: (cw * 0.6).round(), side: ch.round(), gap: scale.round().max(1.0) }
}

/// Celdas libres que necesitan los botones a la derecha de una dirección.
pub fn need(cw: f32, ch: f32, scale: f32) -> usize {
    let m = metrics(cw, ch, scale);
    ((m.lead + 2.0 * m.side + m.gap) / cw).ceil() as usize
}

/// Sitio de los botones de `u`, a la derecha de su última fila (sin salirse de la rejilla).
fn buttons(u: &Url, origin: (f32, f32), offset: i32, cols: usize, cw: f32, ch: f32, scale: f32) -> [(Button, Rect); 2] {
    let m = metrics(cw, ch, scale);
    let r = u.last();
    let (ox, oy) = origin;
    let y = (oy + (r.line + offset) as f32 * ch + (ch - m.side) / 2.0).round();
    let w = 2.0 * m.side + m.gap;
    let x = (ox + (r.end + 1) as f32 * cw + m.lead).min(ox + cols as f32 * cw - w).max(ox).round();
    [
        (Button::Inside, Rect::new(x, y, m.side, m.side)),
        (Button::Outside, Rect::new(x + m.side + m.gap, y, m.side, m.side)),
    ]
}

/// Lo que hay bajo el punto `(x, y)` de un terminal cuya rejilla empieza en `origin`: el botón de
/// una dirección o la dirección. Los botones que solo salen al pasar el ratón cuentan si son los
/// de `prev`, la dirección que ya estaba bajo el ratón.
pub fn hit(
    s: &Shared,
    origin: (f32, f32),
    cell: (f32, f32),
    scale: f32,
    at: (f32, f32),
    prev: Option<&Url>,
) -> Option<(Url, Option<(Button, Rect)>)> {
    let term = &s.term;
    let ((ox, oy), (cw, ch), (x, y)) = (origin, cell, at);
    let (rows, cols) = (term.screen_lines() as i32, term.columns());
    if y < oy || cw <= 0.0 || ch <= 0.0 {
        return None;
    }
    let row = ((y - oy) / ch).floor() as i32;
    if row >= rows {
        return None;
    }
    let offset = term.grid().display_offset() as i32;
    let line = row - offset;
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    let list: Vec<Url> = find(term, line, line, need(cw, ch, scale)).into_iter().filter(|u| !typing(s, u)).collect();
    let on_button =
        |u: &Url| buttons(u, origin, offset, cols, cw, ch, scale).into_iter().find(|(_, r)| r.contains(x, y));
    // Primero los botones que se ven: los fijos y los de la dirección que ya estaba bajo el ratón.
    for u in &list {
        let shown = (u.room && !alt) || prev.is_some_and(|p| p.same(u));
        if let Some(b) = on_button(u).filter(|_| shown && u.last().line == line) {
            return Some((u.clone(), Some(b)));
        }
    }
    let col = ((x - ox) / cw).floor();
    if col < 0.0 || col as usize >= cols {
        return None;
    }
    let col = col as usize;
    list.into_iter()
        .find(|u| u.runs.iter().any(|r| r.line == line && (r.start..=r.end).contains(&col)))
        .map(|u| (u, None))
}

// ───────────────────────── Pintar ─────────────────────────

/// Encima del terminal ya pintado: los botones fijos de las direcciones que se ven y, en la que
/// está bajo el ratón, el subrayado y sus botones.
pub fn draw(ctx: &mut Ctx, pane: &Pane, rect: Rect, pad: f32, hover: Option<&Hover>) {
    let s = pane.shared.lock();
    if s.veiled() {
        return;
    }
    let term = &s.term;
    let (cw, ch, scale) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let origin = crate::draw::grid_origin(term, rect, pad, ch);
    let offset = term.grid().display_offset() as i32;
    let (rows, cols) = (term.screen_lines() as i32, term.columns());
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    let mut list = if alt { Vec::new() } else { find(term, -offset, rows - 1 - offset, need(cw, ch, scale)) };
    list.retain(|u| u.room && !typing(&s, u));
    // La que estaba bajo el ratón, si sigue ahí (la salida puede haberla movido).
    let hover = hover.filter(|h| {
        let line = h.url.last().line;
        find(term, line, line, 0).iter().any(|u| u.same(&h.url))
    });
    let lit = |u: &Url| hover.filter(|h| h.url.same(u)).and_then(|h| h.button).map(|(b, _)| b);
    for u in &list {
        let over = lit(u);
        for (b, r) in buttons(u, origin, offset, cols, cw, ch, scale) {
            button(ctx, L_DECOR, r, b, over == Some(b));
        }
    }
    let Some(h) = hover else { return };
    underline(ctx, &h.url, origin, offset, rows);
    if list.iter().any(|u| u.same(&h.url)) {
        return;
    }
    // Sin sitio: sobre lo que haya a la derecha, con fondo.
    let [(b0, r0), (b1, r1)] = buttons(&h.url, origin, offset, cols, cw, ch, scale);
    let pill = Rect::new(r0.x - scale, r0.y - scale, r1.x + r1.w - r0.x + 2.0 * scale, r0.h + 2.0 * scale);
    let radius = (5.0 * scale).round() + scale;
    let theme = ctx.theme;
    ctx.rounded(L_PANE_UI, pill, radius, theme.border);
    ctx.rounded(
        L_PANE_UI,
        Rect::new(pill.x + scale, pill.y + scale, pill.w - 2.0 * scale, pill.h - 2.0 * scale),
        radius - scale,
        theme.bg,
    );
    let over = lit(&h.url);
    button(ctx, L_PANE_UI, r0, b0, over == Some(b0));
    button(ctx, L_PANE_UI, r1, b1, over == Some(b1));
}

fn underline(ctx: &mut Ctx, u: &Url, (ox, oy): (f32, f32), offset: i32, rows: i32) {
    let (cw, ch) = (ctx.fonts.cell_w, ctx.fonts.cell_h);
    let h = ctx.fonts.underline_h.max(1.0);
    for r in &u.runs {
        let row = r.line + offset;
        if (0..rows).contains(&row) {
            let y = oy + row as f32 * ch + ctx.fonts.underline_y;
            ctx.frame.rect(
                L_DECOR,
                ox + r.start as f32 * cw,
                y,
                (r.end + 1 - r.start) as f32 * cw,
                h,
                ctx.theme.accent,
            );
        }
    }
}

fn button(ctx: &mut Ctx, layer: usize, r: Rect, b: Button, over: bool) {
    let theme = ctx.theme;
    if over {
        ctx.rounded(layer, r, (5.0 * ctx.scale).round(), theme.fg.alpha(0.1));
    }
    let icon = match b {
        Button::Inside => Icon::Globe,
        Button::Outside => Icon::ExternalLink,
    };
    let px = (r.h * 0.7).round() as u32;
    if let Some(g) = ctx.renderer.icon(icon, px) {
        let ix = (r.x + (r.w - px as f32) / 2.0).round();
        let iy = (r.y + (r.h - px as f32) / 2.0).round();
        ctx.frame.glyph(layer, &g, ix, iy, if over { theme.fg } else { theme.muted });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{term_config, Dims};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{CursorShape, Processor, StdSyncHandler};

    fn term(text: &str, cols: usize) -> Term<VoidListener> {
        let mut t = Term::new(term_config(100, CursorShape::Block, false), &Dims { cols, rows: 6 }, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut t, text.replace('\n', "\r\n").as_bytes());
        t
    }

    fn uris(t: &Term<VoidListener>) -> Vec<String> {
        find(t, 0, 5, 5).into_iter().map(|u| u.uri).collect()
    }

    #[test]
    fn finds_urls_in_text() {
        let t = term("editor → http://localhost:4747\n  ➜  Local:   http://localhost:5173/.\n(see https://a.dev/x_(y)), 'http://b.io'", 60);
        assert_eq!(uris(&t), ["http://localhost:4747", "http://localhost:5173/", "https://a.dev/x_(y)", "http://b.io"]);
        let u = &find(&t, 0, 0, 5)[0];
        assert_eq!(u.runs, [Run { line: 0, start: 9, end: 29 }]);
        assert!(u.room);
        // Sin sitio a la derecha para los botones.
        assert!(!find(&t, 2, 2, 5)[0].room);
    }

    #[test]
    fn only_web_and_mail_go_to_the_system() {
        for ok in ["https://midu.dev", "HTTP://localhost:3000/x", "mailto:a@b.c"] {
            assert!(safe_to_open(ok), "{ok}");
        }
        for no in [
            "file:///Applications/Calculator.app",
            "smb://host/share",
            "vscode://x",
            "-aTerminal",
            "https://",
            "",
            "javascript:alert(1)",
            "ñttps://x",
            "https://example.com/a b",
            "https://example.com/\"quote\"",
            "https://example.com/a\\b",
            "https://example.com/\r\n",
        ] {
            assert!(!safe_to_open(no), "{no}");
        }
    }

    #[test]
    fn opens_any_address_as_localhost() {
        assert_eq!(target("http://[::]:8765/"), "http://localhost:8765/");
        assert_eq!(target("http://0.0.0.0:8000"), "http://localhost:8000");
        assert_eq!(target("https://0.0.0.0.example.com/"), "https://0.0.0.0.example.com/");
        assert_eq!(target("https://midu.dev/"), "https://midu.dev/");
    }

    #[test]
    fn ignores_what_is_not_a_url() {
        let t = term("xhttp://no http:// nada https://\nfile:///tmp/a", 40);
        assert!(uris(&t).is_empty());
    }

    #[test]
    fn wrapped_and_osc8() {
        let t = term("go to https://example.com/a/very/long/path ok", 20);
        let all = find(&t, 0, 5, 5);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].uri, "https://example.com/a/very/long/path");
        assert_eq!(all[0].runs.len(), 3);
        // Desde la fila de en medio también se encuentra entera.
        assert_eq!(find(&t, 1, 1, 5)[0].uri, all[0].uri);

        let t = term("PR \x1b]8;;https://github.com/x/y/pull/1\x1b\\#1\x1b]8;;\x1b\\ listo", 40);
        let all = find(&t, 0, 5, 5);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].uri, "https://github.com/x/y/pull/1");
        assert_eq!(all[0].runs, [Run { line: 0, start: 3, end: 4 }]);
    }
}
