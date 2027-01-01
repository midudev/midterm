//! Menú de historial: ↑ en el prompt abre tus comandos anteriores (del fichero de historial de la
//! shell y de esta sesión), filtrados por lo que lleves escrito y con cuándo se ejecutó cada uno.
//!
//! Lo escrito se lee de la propia rejilla: la integración con zsh emite `133;B` justo donde empieza
//! la entrada y guardamos esa posición relativa a la primera fila del prompt. Así sobrevive al
//! scroll y a ⌃L, y el filtro siempre coincide con lo que se ve en pantalla.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Line, Point};

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::layout::Rect;
use crate::pane::{Pane, Shared};
use crate::renderer::L_UI;

/// Filas visibles como mucho.
pub const MAX_ROWS: usize = 10;
/// Comandos distintos que se cargan.
pub const LIMIT: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub cmd: String,
    /// Cuándo se ejecutó (segundos Unix), si se sabe.
    pub when: Option<u64>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ───────────────────────── Origen de los comandos ─────────────────────────

/// Del fichero de historial solo se lee el final: sobra para `LIMIT` comandos distintos y así ↑
/// responde igual de rápido (y sin gastar memoria) con historiales de muchos megas.
const TAIL_BYTES: u64 = 512 * 1024;

/// Historial de zsh o bash en orden cronológico (lo más antiguo primero), con repetidos.
pub fn read_file() -> Vec<Entry> {
    let home = crate::config::home_dir();
    let mut candidates = Vec::new();
    if let Some(z) = std::env::var_os("ZDOTDIR") {
        candidates.push(PathBuf::from(z).join(".zsh_history"));
    }
    candidates.push(home.join(".zsh_history"));
    candidates.push(home.join(".zhistory"));
    candidates.push(home.join(".bash_history"));
    candidates
        .iter()
        .find_map(|p| read_tail(p))
        .map(|mut b| {
            demetafy(&mut b);
            parse(&b)
        })
        .unwrap_or_default()
}

fn read_tail(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let start = f.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    if start > 0 {
        // La primera línea puede venir cortada por la mitad.
        let nl = buf.iter().position(|&b| b == b'\n').map_or(buf.len(), |i| i + 1);
        buf.drain(..nl);
    }
    Some(buf)
}

/// Deshace en el mismo búfer el escape de zsh (0x83 seguido del byte ^ 0x20).
pub fn demetafy(bytes: &mut Vec<u8>) {
    let Some(mut read) = memchr::memchr(0x83, bytes) else { return };
    let mut write = read;
    while read < bytes.len() {
        let mut b = bytes[read];
        read += 1;
        if b == 0x83 {
            let Some(&next) = bytes.get(read) else { break };
            b = next ^ 0x20;
            read += 1;
        }
        bytes[write] = b;
        write += 1;
    }
    bytes.truncate(write);
}

fn parse(bytes: &[u8]) -> Vec<Entry> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    let mut pending = String::new();
    let mut when = None;
    // bash con HISTTIMEFORMAT: "#1700000000" en la línea anterior al comando.
    let mut bash_when = None;
    for line in text.lines() {
        let line = if pending.is_empty() {
            when = bash_when.take();
            // zsh con EXTENDED_HISTORY: ": 1700000000:0;comando"
            let extended = line.strip_prefix(": ").and_then(|rest| {
                let (meta, cmd) = rest.split_once(';')?;
                let t = meta.split(':').next()?.trim().parse::<u64>().ok()?;
                Some((t, cmd))
            });
            match extended {
                Some((t, cmd)) => {
                    when = Some(t);
                    cmd
                },
                None => line,
            }
        } else {
            line
        };
        if let Some(cont) = line.strip_suffix('\\') {
            pending.push_str(cont);
            pending.push('\n');
            continue;
        }
        pending.push_str(line);
        let cmd = std::mem::take(&mut pending);
        let cmd = cmd.trim();
        if let Some(t) = cmd.strip_prefix('#').and_then(|t| t.parse::<u64>().ok()) {
            bash_when = Some(t);
        } else if !cmd.is_empty() && !cmd.starts_with('#') {
            out.push(Entry { cmd: cmd.to_string(), when });
        }
    }
    out
}

/// Comandos ejecutados en esta sesión (en cualquier panel), que zsh quizá aún no ha guardado.
/// Los que empiezan por espacio se omiten: con HIST_IGNORE_SPACE tampoco van al historial. Tampoco
/// los que no se sabe si son exactos: el menú los ejecuta con ↩.
pub fn session<'a>(panes: impl Iterator<Item = &'a Pane>) -> Vec<Entry> {
    let now = SystemTime::now();
    let mut out = Vec::new();
    for p in panes {
        let s = p.shared.lock();
        for b in s.blocks.iter().filter(|b| b.exact && !b.private && !b.restored) {
            let (Some(cmd), Some(started)) = (&b.command, b.started) else { continue };
            if cmd.is_empty() {
                continue;
            }
            let when = now.checked_sub(started.elapsed()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            out.push(Entry { cmd: cmd.clone(), when: when.map(|d| d.as_secs()) });
        }
    }
    out
}

/// Junta el historial del fichero y el de la sesión, ordenado por fecha y con una sola entrada por
/// comando (la más reciente). Devuelve lo más antiguo primero y, como mucho, `limit` comandos.
pub fn merge(file: Vec<Entry>, session: Vec<Entry>, limit: usize) -> Vec<Entry> {
    // Lo que no tiene fecha ordena con la de la entrada anterior: así conserva su sitio.
    let mut last = 0;
    let mut all: Vec<(u64, Entry)> = file
        .into_iter()
        .map(|e| {
            last = e.when.unwrap_or(last);
            (last, e)
        })
        .collect();
    all.extend(session.into_iter().map(|e| (e.when.unwrap_or(u64::MAX), e)));
    crate::sort::by_key(&mut all, |(t, _)| *t); // estable
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, e) in all.into_iter().rev() {
        if out.len() >= limit {
            break;
        }
        // Los de varias líneas no caben en una fila y los que llevan otros caracteres de control no
        // se pueden teclear: el menú no los ofrece (ver `input::command_bytes`).
        if e.cmd.len() > 1000 || e.cmd.contains(|c: char| c == '\u{fffd}' || (c.is_control() && c != '\t')) {
            continue;
        }
        if seen.insert(e.cmd.clone()) {
            out.push(e);
        }
    }
    out.reverse();
    out
}

// ───────────────────────── Lo escrito en el prompt ─────────────────────────

/// Primera fila del prompt del bloque `id`, buscando hacia arriba desde el cursor.
fn mark_top(s: &Shared, id: u64) -> Option<Line> {
    let top = s.term.topmost_line();
    let mut l = s.term.grid().cursor.point.line;
    let mut found = None;
    for _ in 0..200 {
        match crate::blocks::row_mark(&s.term, l) {
            Some(m) if m == id => found = Some(l),
            Some(_) => break,
            None => {},
        }
        if l <= top {
            break;
        }
        l = Line(l.0 - 1);
    }
    found
}

/// Posición del cursor respecto a la primera fila del prompt `id`: (filas, columna).
/// Se llama justo al recibir `133;B`, cuando el cursor está donde empieza la entrada.
pub fn input_offset(s: &Shared, id: u64) -> Option<(i32, usize)> {
    let top = mark_top(s, id)?;
    let cur = s.term.grid().cursor.point;
    Some((cur.line.0 - top.0, cur.column.0))
}

fn current_block(s: &Shared) -> Option<u64> {
    s.blocks.back().map(|b| b.id)
}

/// Lo escrito en el prompt hasta el cursor. `None` si no se sabe (shell sin la marca `133;B`).
pub fn typed_text(s: &Shared) -> Option<String> {
    let (rows, col) = s.input_at?;
    let top = mark_top(s, current_block(s)?)?;
    let start = Point::new(Line(top.0 + rows), Column(col));
    if start.line > s.term.bottommost_line() || col >= s.term.columns() {
        return None;
    }
    let cur = s.term.grid().cursor.point;
    if cur <= start {
        return (cur == start).then(String::new);
    }
    Some(s.term.bounds_to_string(start, cur.sub(&s.term, Boundary::Grid, 1)))
}

/// (línea que separa el prompt del bloque anterior, fila del cursor) en pantalla, para colocar
/// el menú. La primera, en filas con decimales: con el prompt propio va por la fila vacía de
/// encima de los chips.
pub fn anchor(s: &Shared) -> (f32, i32) {
    let off = s.term.grid().display_offset() as i32;
    let cursor = s.term.grid().cursor.point.line.0 + off;
    let top = current_block(s)
        .and_then(|id| mark_top(s, id))
        .map(|l| (l.0 + off) as f32 + crate::draw::block_sep(&s.term, l))
        .unwrap_or(cursor as f32);
    (top, cursor)
}

// ───────────────────────── Menú ─────────────────────────

pub struct HistoryMenu {
    pub pane: usize,
    /// Bloque del prompt en el que se abrió: con un prompt nuevo, el menú se cierra.
    pub block: u64,
    entries: Vec<Entry>,
    query: String,
    /// Índices de `entries` que contienen `query`, de más antiguo a más reciente.
    results: Vec<usize>,
    /// Posición seleccionada dentro de `results`.
    selected: usize,
    /// Fin (exclusivo) de las filas visibles dentro de `results`.
    view_end: usize,
    now: u64,
}

impl HistoryMenu {
    pub fn new(pane: usize, block: u64, entries: Vec<Entry>, query: &str) -> HistoryMenu {
        let mut m = HistoryMenu {
            pane,
            block,
            entries,
            query: query.trim_start().to_string(),
            results: Vec::new(),
            selected: 0,
            view_end: 0,
            now: now_secs(),
        };
        m.refilter();
        m
    }

    /// Actualiza el filtro con lo escrito en el prompt. Al cambiar, vuelve al más reciente.
    pub fn set_query(&mut self, q: &str) {
        let q = q.trim_start();
        if q != self.query {
            self.query = q.to_string();
            self.refilter();
        }
    }

    fn refilter(&mut self) {
        let q = self.query.as_str();
        if q.is_empty() {
            self.results = (0..self.entries.len()).collect();
        } else if q.is_ascii() {
            let nb = q.as_bytes();
            self.results = (0..self.entries.len())
                .filter(|&i| find_ci_ascii(self.entries[i].cmd.as_bytes(), nb).is_some())
                .collect();
        } else {
            let n: Vec<char> = q.chars().map(lower).collect();
            self.results =
                (0..self.entries.len()).filter(|&i| find_ci_chars(&self.entries[i].cmd, &n).is_some()).collect();
        }
        self.selected = self.results.len().saturating_sub(1);
        self.view_end = self.results.len();
    }

    pub fn cmd_at(&self, pos: usize) -> Option<&str> {
        self.results.get(pos).map(|&i| self.entries[i].cmd.as_str())
    }

    pub fn selected_cmd(&self) -> Option<&str> {
        self.cmd_at(self.selected)
    }

    pub fn at_newest(&self) -> bool {
        self.selected + 1 >= self.results.len()
    }

    /// Mueve la selección (negativo = más antiguo), sin dar la vuelta.
    pub fn move_by(&mut self, delta: i32) {
        if self.results.is_empty() {
            return;
        }
        let last = self.results.len() as i64 - 1;
        self.selected = (self.selected as i64 + delta as i64).clamp(0, last) as usize;
        if self.selected >= self.view_end {
            self.view_end = self.selected + 1;
        } else if self.selected + MAX_ROWS < self.view_end {
            self.view_end = self.selected + MAX_ROWS;
        }
    }

    /// Rango visible de `results` con `rows` filas, siempre con la selección dentro.
    fn window(&self, rows: usize) -> (usize, usize) {
        let n = self.results.len();
        let rows = rows.min(n);
        let mut end = self.view_end.clamp(rows, n);
        if self.selected >= end {
            end = self.selected + 1;
        }
        if self.selected + rows < end {
            end = self.selected + rows;
        }
        (end - rows, end)
    }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn find_ci_ascii(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle))
}

fn find_ci_chars(hay: &str, n: &[char]) -> Option<(usize, usize)> {
    if n.is_empty() {
        return Some((0, 0));
    }
    let h: Vec<char> = hay.chars().map(lower).collect();
    if n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()] == n[..]).map(|i| (i, n.len()))
}

/// Dónde está `needle` dentro de `hay` (en caracteres: inicio y longitud), sin distinguir mayúsculas.
pub fn find_ci(hay: &str, needle: &str) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return Some((0, 0));
    }
    if hay.is_ascii() && needle.is_ascii() {
        return find_ci_ascii(hay.as_bytes(), needle.as_bytes()).map(|i| (i, needle.len()));
    }
    let n: Vec<char> = needle.chars().map(lower).collect();
    find_ci_chars(hay, &n)
}

/// «42 min ago», «1 hour ago», «just now»… (en el idioma de la interfaz).
pub fn ago(now: u64, t: u64) -> String {
    use crate::i18n::{plural, S};
    let d = now.saturating_sub(t);
    let n = |unit: u64, one: S, many: S| plural((d / unit) as usize, one, many);
    match d {
        0..=59 => crate::i18n::t(S::JustNow).into(),
        60..=3_599 => crate::i18n::tf(S::MinutesAgo, &[&(d / 60)]),
        3_600..=86_399 => n(3_600, S::HourAgo, S::HoursAgo),
        86_400..=604_799 => n(86_400, S::DayAgo, S::DaysAgo),
        604_800..=2_591_999 => n(604_800, S::WeekAgo, S::WeeksAgo),
        2_592_000..=31_535_999 => n(2_592_000, S::MonthAgo, S::MonthsAgo),
        _ => n(31_536_000, S::YearAgo, S::YearsAgo),
    }
}

// ───────────────────────── Dibujo ─────────────────────────

/// Lo que se ha dibujado, para los clics y la rueda.
pub struct Drawn {
    pub rect: Rect,
    /// (posición en los resultados, fila)
    pub rows: Vec<(usize, Rect)>,
}

fn keycap_w(ctx: &Ctx, label: &str) -> f32 {
    (ctx.text_width(label) + 0.9 * ctx.fonts.cell_w).max((ctx.fonts.cell_h * 1.15).round()).round()
}

/// Tecla dibujada como una pastilla. Devuelve la x final.
fn keycap(ctx: &mut Ctx, x: f32, ty: f32, label: &str, bg: Color) -> f32 {
    let theme = ctx.theme;
    let ch = ctx.fonts.cell_h;
    let (tw, w, h) = (ctx.text_width(label), keycap_w(ctx, label), (ch * 1.15).round());
    let x = x.round();
    ctx.rounded(L_UI, Rect::new(x, (ty + (ch - h) / 2.0).round(), w, h), (5.0 * ctx.scale).round(), bg);
    ctx.text(L_UI, (x + (w - tw) / 2.0).round(), ty, label, theme.fg, font::REGULAR);
    x + w
}

/// Comando con la parte que coincide con lo escrito resaltada.
fn command(ctx: &mut Ctx, x: f32, ty: f32, text: &str, query: &str) {
    let theme = ctx.theme;
    let Some((a, n)) = find_ci(text, query).filter(|_| !query.is_empty()) else {
        ctx.text(L_UI, x, ty, text, theme.fg, font::REGULAR);
        return;
    };
    let byte_at = |char_idx: usize| text.char_indices().nth(char_idx).map_or(text.len(), |(b, _)| b);
    let (ba, bb) = (byte_at(a), byte_at(a + n));
    let dim = theme.fg.mix(theme.muted, 0.5);
    let x = ctx.text(L_UI, x, ty, &text[..ba], dim, font::REGULAR);
    let x = ctx.text(L_UI, x, ty, &text[ba..bb], theme.fg, font::BOLD);
    ctx.text(L_UI, x, ty, &text[bb..], dim, font::REGULAR);
}

/// Dibuja el menú pegado al prompt: encima si cabe y, si no, debajo de la línea del cursor.
/// `pane` y `pad`: rectángulo y margen interior del panel; `oy`: y de su primera fila (ver
/// `draw::grid_origin`); `prompt`: lo que devuelve [`anchor`].
pub fn draw(
    ctx: &mut Ctx,
    menu: &HistoryMenu,
    pane: Rect,
    pad: f32,
    oy: f32,
    prompt: (f32, i32),
    hover: Option<(f32, f32)>,
) -> Drawn {
    let theme = ctx.theme;
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
    let line = s.round().max(1.0);
    let base = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    let bg = Color([base.0[0], base.0[1], base.0[2], 1.0]);
    let tint = |t: f32| bg.mix(theme.fg, t);
    let header_h = (ch * 1.9).round();
    let footer_h = (ch * 1.9).round();
    let row_h = (ch * 1.55).round();
    let list_pad = (6.0 * s).round();
    // Bordes de arriba y abajo + las dos líneas que separan la cabecera y el pie.
    let chrome = header_h + footer_h + 2.0 * list_pad + 4.0 * line;

    // Encima del prompt si cabe entero; si no, debajo del cursor; si no, donde haya más sitio.
    let inset = (pad * 0.5).max(4.0 * s).round();
    let gap = (4.0 * s).round();
    // Encima, el borde va justo sobre la línea del bloque: con hueco asomaría media línea de la salida anterior.
    let above_bottom = (oy + prompt.0 * ch).round();
    let below_top = oy + (prompt.1 + 1) as f32 * ch + gap;
    let (min_y, max_y) = (pane.y + inset, pane.y + pane.h - inset);
    let wanted = menu.results.len().clamp(1, MAX_ROWS);
    let fit = |space: f32| (((space - chrome) / row_h).floor().max(0.0) as usize).min(wanted);
    let (up, down) = (fit(above_bottom - min_y), fit(max_y - below_top));
    let (above, n) = if up == wanted {
        (true, wanted)
    } else if down == wanted {
        (false, wanted)
    } else if up >= down {
        (true, up.max(1))
    } else {
        (false, down.max(1))
    };
    let h = chrome + n as f32 * row_h;
    let y = if above { above_bottom - h } else { below_top };
    let r = Rect::new((pane.x + inset).round(), y.min(max_y - h).max(min_y).round(), (pane.w - 2.0 * inset).round(), h);

    let radius = (10.0 * s).round();
    ctx.rounded(L_UI, r, radius, theme.border);
    ctx.rounded(L_UI, Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line), radius - line, bg);
    let left = (r.x + 1.2 * cw).round();
    let cap = tint(0.13);

    // Cabecera: atajos para moverse.
    let ty = (r.y + line + (header_h - ch) / 2.0).round();
    let x = keycap(ctx, left, ty, "↑", cap);
    let x = keycap(ctx, x + (4.0 * s).round(), ty, "↓", cap);
    let x = ctx.text(
        L_UI,
        (x + 0.6 * cw).round(),
        ty,
        crate::i18n::t(crate::i18n::S::HistToNavigate),
        theme.muted,
        font::REGULAR,
    );
    let x = keycap(ctx, x + 1.6 * cw, ty, "esc", cap);
    ctx.text(L_UI, (x + 0.6 * cw).round(), ty, crate::i18n::t(crate::i18n::S::HistToClose), theme.muted, font::REGULAR);
    let sep_y = r.y + line + header_h;
    ctx.rect(L_UI, Rect::new(r.x + line, sep_y, r.w - 2.0 * line, line), theme.border);

    // Lista: lo más reciente abajo, junto al prompt.
    let list_y = sep_y + line + list_pad;
    let (rx, rw) = (r.x + list_pad, r.w - 2.0 * list_pad);
    let total = menu.results.len();
    let (start, end) = menu.window(n);
    let mut rows = Vec::with_capacity(end - start);
    if total == 0 {
        let msg = if menu.query.is_empty() {
            crate::i18n::t(crate::i18n::S::HistEmpty).to_string()
        } else {
            crate::i18n::tf(crate::i18n::S::HistNoMatch, &[&menu.query])
        };
        let max = ((rw - 2.4 * cw) / cw).max(4.0) as usize;
        ctx.text(
            L_UI,
            left,
            (list_y + (row_h - ch) / 2.0).round(),
            &truncate(&ctx.shown(&msg), max),
            theme.muted,
            font::REGULAR,
        );
    }
    let small = font::UI | font::SMALL;
    let small_dy = (ctx.fonts.baseline - ctx.fonts.cell(small).baseline).round();
    for (i, pos) in (start..end).enumerate() {
        let row = Rect::new(rx, list_y + i as f32 * row_h, rw, row_h);
        rows.push((pos, row));
        let entry = &menu.entries[menu.results[pos]];
        let selected = pos == menu.selected;
        let row_radius = (6.0 * s).round();
        if selected {
            ctx.rounded(L_UI, row, row_radius, tint(0.09));
        } else if hover.is_some_and(|(hx, hy)| row.contains(hx, hy)) {
            ctx.rounded(L_UI, row, row_radius, tint(0.045));
        }
        let ty = (row.y + (row_h - ch) / 2.0).round();

        let when = entry
            .when
            .map(|t| crate::agentstatus::duration(Duration::from_secs(menu.now.saturating_sub(t))))
            .unwrap_or_default();
        let tx = (row.x + row.w - ctx.text_width_in(&when, small) - 0.9 * cw).round();
        ctx.text(L_UI, tx, ty + small_dy, &when, theme.muted, small);

        // Alineado con la cabecera y el pie.
        let cx = left;
        let max = (((tx - cx) / cw).floor().max(0.0) as usize).saturating_sub(2).max(4);
        let cmd = truncate(&ctx.shown(&entry.cmd), max);
        command(ctx, cx, ty, &cmd, &menu.query);
    }

    // Barra de desplazamiento si no cabe todo.
    if total > n {
        let track = n as f32 * row_h;
        let th = (track * n as f32 / total as f32).max(16.0 * s).min(track);
        let ty = list_y + (track - th) * start as f32 / (total - n) as f32;
        let bw = (3.0 * s).round();
        let bx = (r.x + r.w - line - (list_pad + bw) / 2.0).round();
        ctx.rounded(L_UI, Rect::new(bx, ty.round(), bw, th.round()), bw / 2.0, tint(0.22));
    }

    // Pie: título, cuántos hay y qué hacen ↩ y ⇥.
    let fy = r.y + r.h - line - footer_h;
    ctx.rect(L_UI, Rect::new(r.x + line, fy - line, r.w - 2.0 * line, line), theme.border);
    let ty = (fy + (footer_h - ch) / 2.0).round();
    let x = ctx.text(
        L_UI,
        left,
        ty,
        crate::i18n::t(crate::i18n::S::HistTitle),
        theme.fg.mix(theme.muted, 0.35),
        font::REGULAR,
    );
    let count = if menu.query.is_empty() {
        total.to_string()
    } else {
        crate::i18n::tf(crate::i18n::S::HistCount, &[&total, &menu.entries.len()])
    };
    let used = ctx.text(L_UI, (x + 1.2 * cw).round(), ty, &count, theme.muted, font::REGULAR);
    let hints = [("↩", crate::i18n::t(crate::i18n::S::HistRun)), ("⇥", crate::i18n::t(crate::i18n::S::HistEdit))];
    let hints_w: f32 =
        hints.iter().map(|(k, l)| keycap_w(ctx, k) + 0.6 * cw + ctx.text_width(l)).sum::<f32>() + 1.6 * cw;
    let mut hx = r.x + r.w - 1.2 * cw - hints_w;
    if hx > used + 2.0 * cw {
        for (i, (k, l)) in hints.iter().enumerate() {
            if i > 0 {
                hx += 1.6 * cw;
            }
            hx = keycap(ctx, hx, ty, k, cap);
            hx = ctx.text(L_UI, (hx + 0.6 * cw).round(), ty, l, theme.muted, font::REGULAR);
        }
    }

    Drawn { rect: r, rows }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(cmd: &str, when: Option<u64>) -> Entry {
        Entry { cmd: cmd.into(), when }
    }

    #[test]
    fn zsh_meta_bytes_are_decoded_in_place() {
        let mut bytes = vec![b'a', 0x83, 0xa3, b'b', 0x83, 0x20, 0x83];
        demetafy(&mut bytes);
        assert_eq!(bytes, [b'a', 0x83, b'b', 0]);
    }

    #[test]
    fn parses_zsh_and_bash_formats() {
        let zsh = b": 1700000000:0;git status\n: 1700000060:2;echo a\\\nb\nls -la\n";
        assert_eq!(
            parse(zsh),
            vec![e("git status", Some(1_700_000_000)), e("echo a\nb", Some(1_700_000_060)), e("ls -la", None)]
        );
        let bash = b"#1700000000\nmake\nnpm test\n# un comentario\n";
        assert_eq!(parse(bash), vec![e("make", Some(1_700_000_000)), e("npm test", None)]);
        // Un comando que empieza por ": " sin formato extendido se queda tal cual.
        assert_eq!(parse(b": hola;adios\n"), vec![e(": hola;adios", None)]);
    }

    #[test]
    fn merge_sorts_dedups_and_keeps_latest() {
        let file = vec![e("viejo", None), e("ls", Some(100)), e("cd ..", Some(200)), e("ls", Some(300))];
        let session = vec![e("cd ..", Some(400)), e("claude", Some(500))];
        let cmds: Vec<String> = merge(file, session, 10).into_iter().map(|e| e.cmd).collect();
        assert_eq!(cmds, ["viejo", "ls", "cd ..", "claude"]);
        let few = merge(vec![e("a", Some(1)), e("b", Some(2)), e("c", Some(3))], vec![], 2);
        assert_eq!(few, vec![e("b", Some(2)), e("c", Some(3))]);
        // Nada de varias líneas ni con teclas escondidas (un ^M las ejecutaría al escribirlas).
        let odd = ["a\nb", "a\rb", "a\x1b[200~b", "rm \u{fffd}", "a\tb"].map(|c| e(c, None)).to_vec();
        assert_eq!(merge(vec![], odd, 10), vec![e("a\tb", None)]);
    }

    #[test]
    fn filters_and_navigates() {
        let entries = ["git status", "ls", "git push", "cargo build", "GIT log"].map(|c| e(c, None)).to_vec();
        let mut m = HistoryMenu::new(1, 1, entries, "");
        assert_eq!(m.selected_cmd(), Some("GIT log"));
        assert!(m.at_newest());
        m.move_by(-1);
        assert_eq!(m.selected_cmd(), Some("cargo build"));
        m.move_by(-10);
        assert_eq!(m.selected_cmd(), Some("git status"));
        m.set_query("git");
        assert_eq!(m.results.len(), 3);
        assert_eq!(m.selected_cmd(), Some("GIT log"));
        m.set_query("zzz");
        assert_eq!(m.selected_cmd(), None);
        m.move_by(-1);
        assert_eq!(find_ci("Cargo Build", "build"), Some((6, 5)));
    }

    #[test]
    fn window_follows_selection() {
        let entries: Vec<Entry> = (0..30).map(|i| e(&format!("cmd {i}"), None)).collect();
        let mut m = HistoryMenu::new(1, 1, entries, "");
        assert_eq!(m.window(MAX_ROWS), (20, 30));
        m.move_by(-12);
        assert_eq!(m.window(MAX_ROWS), (17, 27));
        // Con menos sitio, la selección sigue a la vista.
        assert_eq!(m.window(3), (17, 20));
        m.move_by(100);
        assert_eq!(m.window(MAX_ROWS), (20, 30));
    }

    #[test]
    fn relative_times() {
        let now = 1_000_000_000;
        assert_eq!(ago(now, now - 5), "just now");
        assert_eq!(ago(now, now - 42 * 60), "42 min ago");
        assert_eq!(ago(now, now - 3_600), "1 hour ago");
        assert_eq!(ago(now, now - 11 * 3_600), "11 hours ago");
        assert_eq!(ago(now, now - 3 * 86_400), "3 days ago");
        assert_eq!(ago(now, now + 30), "just now");
    }
}
