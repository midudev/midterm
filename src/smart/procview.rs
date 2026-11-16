//! Vista del panel de procesos: tus procesos con su CPU, memoria y cuánto llevan en marcha, en el
//! orden que elijas, buscados según escribes (sin abrir nada antes), y pararlos con ⌘⌫.

use std::time::SystemTime;

use super::*;
use crate::procs::{self, Pressure, Proc};

/// Un proceso, con el panel de midterm que lo lanzó (si lo lanzó uno).
pub struct ProcRow {
    pub proc: Proc,
    pub pane: Option<usize>,
    /// Carpeta del proceso, abreviada (`~/Dev/app`).
    pub project: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Cpu,
    Mem,
    /// Los que acaban de arrancar, primero.
    Recent,
}

impl Sort {
    fn next(self) -> Sort {
        match self {
            Sort::Cpu => Sort::Mem,
            Sort::Mem => Sort::Recent,
            Sort::Recent => Sort::Cpu,
        }
    }

    fn prev(self) -> Sort {
        self.next().next()
    }
}

/// Lo propio del panel de procesos.
#[derive(Default)]
pub(super) struct ProcView {
    pub(super) sort: Sort,
    /// Lo escrito en el buscador.
    pub(super) filter: String,
    /// Ha cambiado la búsqueda: al pintar se elige lo que mejor encaja, para que ⏎ y ⌘⌫ vayan a
    /// él.
    pick: bool,
}

/// Columnas de la derecha (CPU, memoria y tiempo): su borde derecho, si caben.
struct Cols {
    cpu: f32,
    mem: Option<f32>,
    time: Option<f32>,
    /// Hasta dónde llega el texto de la izquierda.
    text_end: f32,
}

const CPU_W: f32 = 6.0;
const MEM_W: f32 = 7.0;
const TIME_W: f32 = 6.0;
const COL_GAP: f32 = 2.0;

impl Cols {
    /// Con poco ancho se quitan primero el tiempo y luego la memoria: el nombre no baja de 16
    /// columnas.
    fn fit(left: f32, right: f32, cw: f32) -> Cols {
        let room = |cols: f32| right - left >= (16.0 + cols) * cw;
        let with_mem = room(CPU_W + MEM_W + 2.0 * COL_GAP);
        let with_time = room(CPU_W + MEM_W + TIME_W + 3.0 * COL_GAP);
        let mut x = right;
        let mut take = |on: bool, w: f32| {
            on.then(|| {
                let edge = x;
                x -= (w + COL_GAP) * cw;
                edge
            })
        };
        let time = take(with_time, TIME_W);
        let mem = take(with_mem, MEM_W);
        let cpu = take(true, CPU_W).unwrap_or(right);
        Cols { cpu, mem, time, text_end: x }
    }
}

impl SmartPane {
    /// Teclas propias del panel de procesos: lo que escribes va directo al buscador. `None`: son
    /// de las de todos los paneles (moverse con las flechas, ⏎ para ir a la pestaña, `Esc` para
    /// volver…).
    pub(super) fn procs_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Option<Intent> {
        let v = &mut self.procs;
        match &ev.logical_key {
            // Con algo escrito, `Esc` lo borra; si no, vuelve como en los demás paneles.
            Key::Named(NamedKey::Escape) if !v.filter.is_empty() => v.filter.clear(),
            Key::Named(NamedKey::Backspace) => {
                v.filter.pop()?;
            },
            Key::Named(NamedKey::Tab) => {
                v.sort = if mods.shift_key() { v.sort.prev() } else { v.sort.next() };
                self.reveal = true;
                return Some(Intent::Redraw);
            },
            Key::Named(
                NamedKey::Escape
                | NamedKey::Enter
                | NamedKey::ArrowUp
                | NamedKey::ArrowDown
                | NamedKey::PageUp
                | NamedKey::PageDown
                | NamedKey::Home
                | NamedKey::End,
            ) => return None,
            _ => match ev.text.as_deref() {
                // Un espacio al principio no busca nada.
                Some(t) if t.trim().is_empty() && v.filter.is_empty() => return Some(Intent::None),
                Some(t) if !t.is_empty() && !t.chars().any(char::is_control) => v.filter.push_str(t),
                _ => return None,
            },
        }
        // Lo que mejor encaja, arriba y elegido.
        v.pick = !v.filter.is_empty();
        self.scroll = 0.0;
        Some(Intent::Redraw)
    }

    /// Teclas con ⌘ del panel de procesos: ⌘⌫ para el elegido (⇧⌘⌫ lo mata ya, sin esperar; otra
    /// vez mientras se para, también). `None`: no es suya.
    pub fn procs_cmd_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Option<Intent> {
        if self.kind != Kind::Procs || ev.logical_key != Key::Named(NamedKey::Backspace) {
            return None;
        }
        let pid = match self.selected {
            Some(RowKey::Proc(pid)) if self.rows.iter().any(|r| r.key == RowKey::Proc(pid)) => Some(pid),
            _ => None,
        };
        Some(pid.map_or(Intent::None, |p| Intent::StopProc(p, mods.shift_key())))
    }

    /// Clic en la cabecera: ordenar por esa columna. En el buscador basta con que el panel tenga
    /// el foco, que ya lo da el clic.
    pub(super) fn procs_press(&mut self, hit: Hit) -> Intent {
        match hit {
            Hit::Sort(s) => {
                self.procs.sort = s;
                self.reveal = true;
            },
            Hit::Filter => {},
            _ => return Intent::None,
        }
        Intent::Redraw
    }

    pub(super) fn draw_procs(&mut self, ctx: &mut Ctx, focused: bool, data: &Data, bg: Color) {
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let theme = ctx.theme;
        let full = self.body;
        if data.procs_loading {
            self.content_h = 0.0;
            center_text(ctx, full, t(S::SmartProcsLoading), None);
            return;
        }
        let head_h = (ch * 1.9).round();
        let list = Rect::new(full.x, full.y + head_h, full.w, (full.h - head_h).max(0.0));
        // El desplazamiento y la rueda cuentan solo la lista: la cabecera se queda quieta.
        self.body = list;

        let needle = self.procs.filter.to_lowercase();
        let mut shown: Vec<&ProcRow> = data.procs.iter().filter(|p| matches(p, &needle)).collect();
        sort_rows(&mut shown, self.procs.sort);
        if !needle.is_empty() {
            // Primero los que se llaman así; dentro de cada grupo, el orden elegido (es estable).
            shown.sort_by_cached_key(|p| rank(p, &needle));
        }
        if std::mem::take(&mut self.procs.pick) {
            if let Some(p) = shown.first() {
                self.selected = Some(RowKey::Proc(p.proc.pid));
            }
        }

        // Como en los agentes y los puertos: el nombre con la fuente del sistema y, debajo y en
        // pequeño, de qué es. Las cifras de las columnas siguen en la del terminal para que se
        // alineen unas con otras.
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let num_dy = (ui.baseline - ctx.fonts.cell(font::REGULAR).baseline).round();
        let pad_v = (ch * 0.5).round();
        let sub_gap = (ch * 0.12).round();
        let pad = (cw * 1.5).round();
        let cols = Cols::fit(list.x + pad, list.x + list.w - pad, cw);
        let row_h = (ui.h + 2.0 * pad_v + sub_gap + small.h).round();
        let mut top = 0.0;
        for p in &shown {
            self.rows.push(RowAct {
                key: RowKey::Proc(p.proc.pid),
                pane: p.pane,
                url: None,
                working: false,
                here: false,
                top,
                h: row_h,
            });
            top += row_h;
        }
        self.content_h = top + (ch * 0.4).round();
        self.settle_scroll();

        if shown.is_empty() {
            center_text(ctx, list, &tf(S::SmartNoProcsMatch, &[&self.procs.filter]), None);
        }
        let now = SystemTime::now();
        let tx = list.x + pad;
        let right_edge = list.x + list.w - pad;
        let bs = (ch * 1.3).round();
        for (i, p) in shown.iter().enumerate() {
            let RowAct { top, h, .. } = self.rows[i];
            let y = (list.y + top - self.scroll).round();
            if y + h <= list.y || y >= list.y + list.h {
                continue;
            }
            let pr = &p.proc;
            let r = Rect::new(list.x, y, list.w, h);
            let selected = self.selected == Some(RowKey::Proc(pr.pid));
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Button(j, _)) if j == i);
            row_background(ctx, r, selected, hovered, focused);
            self.hits.push((clip(r, list), Hit::Row(i)));
            let line1 = y + pad_v;
            let line2 = line1 + ui.h + sub_gap;
            // Mientras se para, la fila se apaga; los de macOS van siempre algo apagados.
            let stopping = data.stopping.contains(&pr.pid);
            let fade = if stopping {
                0.5
            } else if pr.system {
                0.3
            } else {
                0.0
            };
            let faded = |c: Color| c.mix(theme.bg, fade);

            // Línea 1, a la derecha: CPU, memoria y tiempo.
            let num_y = line1 + num_dy;
            right_text(ctx, cols.cpu, num_y, &cpu_text(pr.cpu), faded(cpu_color(theme, pr.cpu)));
            if let Some(x) = cols.mem {
                right_text(ctx, x, num_y, &bytes_text(pr.mem), faded(theme.fg));
            }
            if let Some(x) = cols.time {
                let age = now.duration_since(pr.started).unwrap_or_default();
                right_text(ctx, x, num_y, &age_text(age.as_secs()), faded(theme.muted));
            }

            // Línea 1: nombre, si está detenido y los puertos en que escucha (estos, en la fuente
            // del terminal, como en el panel de puertos).
            let name = ctx.fit(&pr.name, (cols.text_end - tx).max(cw), font::UI | font::BOLD);
            let mut x = ctx.text(L_TERM, tx, line1, &name, faded(theme.fg), font::UI | font::BOLD);
            let mut tags: Vec<(String, Color, u8)> = Vec::new();
            if pr.suspended {
                tags.push((t(S::SmartProcSuspended).to_string(), theme.ansi[3], font::UI));
            }
            tags.extend(pr.ports.iter().take(2).map(|port| (format!(":{port}"), theme.accent, font::REGULAR)));
            if pr.ports.len() > 2 {
                tags.push((format!("+{}", pr.ports.len() - 2), theme.muted, font::UI));
            }
            for (tag, color, style) in tags {
                if x + cw + ctx.text_width_in(&tag, style) > cols.text_end {
                    break;
                }
                let ty = if style & font::UI != 0 { line1 } else { num_y };
                x = ctx.text(L_TERM, x + cw, ty, &tag, faded(color), style);
            }

            // Línea 2, a la derecha: «Parando…», los botones (ratón encima o fila elegida) o el pid.
            // La pestaña que lo lanzó no se nombra: se va a ella con la flecha.
            let l2_right;
            if stopping {
                let label = t(S::SmartStopping);
                let lx = (right_edge - ctx.text_width_in(label, font::UI | font::SMALL)).round();
                ctx.text(L_TERM, lx, line2, label, theme.error, font::UI | font::SMALL);
                let size = (ch * 0.62).round();
                let sx = lx - cw * 0.7 - size / 2.0;
                crate::draw::draw_spinner(ctx, L_TERM, sx, line2 + small.h / 2.0, size, data.spin, theme.error);
                l2_right = sx - size / 2.0 - cw;
            } else if hovered || (selected && focused) {
                let mut buttons: Vec<(Btn, Icon)> = Vec::new();
                if !procs::protected(pr) {
                    buttons.push((Btn::Kill, Icon::Trash));
                }
                if p.pane.is_some() {
                    buttons.push((Btn::Go, Icon::ArrowRight));
                }
                let by = (line2 + (small.h - bs) / 2.0).round();
                let mut bx = right_edge;
                for (b, icon) in buttons {
                    bx -= bs;
                    let br = Rect::new(bx, by, bs, bs);
                    let over = self.hover == Some(Hit::Button(i, b));
                    let tint = (b == Btn::Kill).then_some(theme.error);
                    icon_button(ctx, L_TERM, br, icon, over, tint, 0.55);
                    self.hits.push((clip(br, list), Hit::Button(i, b)));
                    bx -= (3.0 * s).round();
                }
                l2_right = bx - cw;
            } else {
                let pid = tf(S::SmartPid, &[&pr.pid]);
                let px = (right_edge - ctx.text_width_in(&pid, font::UI | font::SMALL)).round();
                ctx.text(L_TERM, px, line2, &pid, faded(theme.muted).alpha(0.8), font::UI | font::SMALL);
                l2_right = px - cw * 2.0;
            }

            // Línea 2: la app o lo que ejecuta, y su carpeta.
            let detail = ctx.fit(&detail(p), (l2_right - tx).max(cw), font::UI | font::SMALL);
            ctx.text(L_TERM, tx, line2, &detail, faded(theme.muted), font::UI | font::SMALL);
        }

        self.draw_procs_head(
            ctx,
            Rect::new(full.x, full.y, full.w, head_h),
            &cols,
            (shown.len(), data.procs.len()),
            focused,
            bg,
        );
    }

    /// Cabecera fija: el filtro (o cuántos procesos hay) y las columnas, que ordenan con un clic.
    fn draw_procs_head(
        &mut self,
        ctx: &mut Ctx,
        r: Rect,
        cols: &Cols,
        (shown, total): (usize, usize),
        focused: bool,
        bg: Color,
    ) {
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let line = s.round().max(1.0);
        ctx.rect(L_PANE_UI, r, bg);
        let inset = (cw * 1.5).round();
        ctx.frame.rect(L_PANE_UI, r.x + inset, r.y + r.h - line, r.w - 2.0 * inset, line, theme.border);
        let ui_h = ctx.fonts.cell(font::UI).h;
        let ty = (r.y + (r.h - ui_h) / 2.0).round();

        let columns = [
            (Sort::Cpu, Some(cols.cpu), CPU_W, "CPU"),
            (Sort::Mem, cols.mem, MEM_W, t(S::SmartColMem)),
            (Sort::Recent, cols.time, TIME_W, t(S::SmartColTime)),
        ];
        for (sort, right, w, label) in columns {
            let Some(right) = right else { continue };
            let active = self.procs.sort == sort;
            let over = self.hover == Some(Hit::Sort(sort));
            let color = if active {
                theme.accent
            } else if over {
                theme.fg
            } else {
                theme.muted
            };
            let style = if active { font::UI | font::BOLD } else { font::UI };
            ctx.text(L_PANE_UI, (right - ctx.text_width_in(label, style)).round(), ty, label, color, style);
            let hw = (w + COL_GAP) * cw;
            self.hits.push((Rect::new(right - w * cw - cw, r.y, hw, r.h), Hit::Sort(sort)));
        }

        // A la izquierda, el buscador: la lupa y lo escrito o, sin nada, entre cuántos busca.
        let end = cols.text_end;
        let filter = &self.procs.filter;
        let mut x = r.x + inset;
        let icon_px = (ch * 0.8).round() as u32;
        if let Some(g) = ctx.renderer.icon(Icon::Search, icon_px) {
            let iy = (r.y + (r.h - icon_px as f32) / 2.0).round();
            let color = if !filter.is_empty() {
                theme.accent
            } else if focused || self.hover == Some(Hit::Filter) {
                theme.fg
            } else {
                theme.muted
            };
            ctx.frame.glyph(L_PANE_UI, &g, x, iy, color);
            x += icon_px as f32 + (cw * 0.8).round();
        }
        let count = format!("{shown}/{total}");
        if !filter.is_empty() {
            let room = (end - x - ctx.text_width_in(&count, font::UI) - 2.0 * cw).max(cw);
            let shown = ctx.fit(filter, room, font::UI);
            x = ctx.text(L_PANE_UI, x, ty, &shown, theme.fg, font::UI);
        }
        if focused {
            let caret =
                Rect::new(x + line, ty + (ui_h * 0.1).round(), (1.5 * s).round().max(1.0), (ui_h * 0.8).round());
            ctx.rect(L_PANE_UI, caret, theme.accent);
        }
        if filter.is_empty() {
            let px = if focused { x + cw * 0.5 } else { x };
            let room = (end - px).max(cw);
            // Si no cabe entre cuántos busca, solo «Buscar…».
            let mut label = i18n::plural(total, S::SmartProcsSearch1, S::SmartProcsSearchN);
            if ctx.text_width_in(&label, font::UI) > room {
                label = t(S::SmartProcsSearch).to_string();
            }
            let label = ctx.fit(&label, room, font::UI);
            ctx.text(L_PANE_UI, px, ty, &label, theme.muted, font::UI);
        } else if x + 2.0 * cw + ctx.text_width_in(&count, font::UI) <= end {
            ctx.text(L_PANE_UI, x + 2.0 * cw, ty, &count, theme.muted, font::UI);
        }
        self.hits.push((Rect::new(r.x, r.y, (end - r.x).max(0.0), r.h), Hit::Filter));
    }
}

/// Resumen de la barra: la CPU de la máquina y la memoria usada (con color si aprieta).
pub(super) fn summary(theme: &crate::config::Theme, data: &Data) -> Vec<(String, Color)> {
    if data.procs_loading {
        return Vec::new();
    }
    let sys = data.system;
    let cpu = tf(S::SmartProcsCpu, &[&format!("{} %", sys.cpu.round() as u32)]);
    let mem = ram_text(sys.mem_used, sys.mem_total);
    let mem_color = match sys.pressure {
        Pressure::Normal => theme.muted,
        Pressure::Warn => theme.ansi[3],
        Pressure::Critical => theme.error,
    };
    vec![(cpu, theme.muted), (mem, mem_color)]
}

fn matches(p: &ProcRow, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let pr = &p.proc;
    let has = |s: &str| s.to_lowercase().contains(needle);
    has(&pr.name)
        || has(&pr.command)
        || pr.app.as_deref().is_some_and(has)
        || has(&p.project)
        || pr.pid.to_string().starts_with(needle)
        || pr.ports.iter().any(|port| format!(":{port}").contains(needle))
}

/// Cuánto se parece al nombre: 0 si empieza por lo buscado, 1 si lo lleva (o su app) y 2 si
/// solo encaja por el comando, la carpeta, el pid o un puerto.
fn rank(p: &ProcRow, needle: &str) -> u8 {
    let name = p.proc.name.to_lowercase();
    if name.starts_with(needle) {
        0
    } else if name.contains(needle) || p.proc.app.as_deref().is_some_and(|a| a.to_lowercase().contains(needle)) {
        1
    } else {
        2
    }
}

fn sort_rows(v: &mut [&ProcRow], by: Sort) {
    match by {
        // En décimas: dos procesos casi iguales no se cambian de sitio en cada lectura.
        Sort::Cpu => v.sort_by(|a, b| {
            let tenths = |p: &ProcRow| (p.proc.cpu * 10.0).round() as i64;
            tenths(b).cmp(&tenths(a)).then(b.proc.mem.cmp(&a.proc.mem))
        }),
        Sort::Mem => v.sort_by_key(|p| std::cmp::Reverse(p.proc.mem)),
        Sort::Recent => v.sort_by_key(|p| std::cmp::Reverse(p.proc.started)),
    }
}

/// La app (para los ayudantes) o lo que ejecuta, si dice algo más que el nombre, y su carpeta.
fn detail(p: &ProcRow) -> String {
    let pr = &p.proc;
    let what = match &pr.app {
        Some(app) if *app != pr.name => app.as_str(),
        _ if pr.command.trim_start_matches('-') != pr.name => pr.command.as_str(),
        _ => "",
    };
    [what, p.project.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn right_text(ctx: &mut Ctx, right: f32, y: f32, text: &str, color: Color) {
    let x = (right - ctx.text_width(text)).round();
    ctx.text(L_TERM, x, y, text, color, font::REGULAR);
}

/// La parte de `r` que cae dentro de `area` (en vertical): una fila medio tapada por la cabecera
/// no se lleva sus clics.
fn clip(r: Rect, area: Rect) -> Rect {
    let top = r.y.max(area.y);
    let bottom = (r.y + r.h).min(area.y + area.h);
    Rect::new(r.x, top, r.w, (bottom - top).max(0.0))
}

fn cpu_color(theme: &crate::config::Theme, cpu: f32) -> Color {
    if cpu >= 90.0 {
        theme.error
    } else if cpu >= 40.0 {
        theme.ansi[3]
    } else if cpu < 0.05 {
        theme.muted
    } else {
        theme.fg
    }
}

/// Con un decimal hasta 10 % (como el Monitor de Actividad) y sin él a partir de ahí.
fn cpu_text(cpu: f32) -> String {
    if cpu < 9.95 {
        format!("{} %", decimal(cpu.max(0.0) as f64, 1))
    } else {
        format!("{} %", cpu.round() as u32)
    }
}

/// Tamaño en unidades de 1024, como el Monitor de Actividad (que también las llama KB, MB, GB).
fn bytes_text(b: u64) -> String {
    const K: f64 = 1024.0;
    let b = b as f64;
    if b < K * K {
        format!("{} KB", (b / K).round() as u64)
    } else if b < 1000.0 * K * K {
        format!("{} MB", (b / (K * K)).round() as u64)
    } else {
        let gb = b / (K * K * K);
        format!("{} GB", if gb >= 100.0 { decimal(gb, 0) } else { decimal(gb, 1) })
    }
}

/// Memoria de la máquina, corta: «RAM 18/36 GB». En GB enteros (de 1024, como el resto); con
/// un decimal por debajo de 1 GB, que «RAM 0/8 GB» no dice nada.
fn ram_text(used: u64, total: u64) -> String {
    const G: f64 = 1024.0 * 1024.0 * 1024.0;
    let (used, total) = (used as f64 / G, total as f64 / G);
    let used = if used < 1.0 { decimal(used, 1) } else { decimal(used, 0) };
    tf(S::SmartProcsMem, &[&used, &decimal(total, 0)])
}

/// Número con `places` decimales y la coma del idioma; sin «,0» si es exacto.
fn decimal(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    let s = s.strip_suffix(".0").unwrap_or(&s).to_string();
    s.replace('.', t(S::DecimalPoint))
}

/// Cuánto lleva en marcha, corto para que quepa en su columna.
fn age_text(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..86400 => format!("{} h", secs / 3600),
        _ => format!("{} d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let dp = t(S::DecimalPoint);
        assert_eq!(cpu_text(0.0), "0 %");
        assert_eq!(cpu_text(4.24), format!("4{dp}2 %"));
        assert_eq!(cpu_text(42.4), "42 %");
        assert_eq!(cpu_text(312.0), "312 %");
        assert_eq!(bytes_text(512 * 1024), "512 KB");
        assert_eq!(bytes_text(845 * 1024 * 1024), "845 MB");
        assert_eq!(bytes_text(1288 * 1024 * 1024), format!("1{dp}3 GB"));
        assert_eq!(bytes_text(36 * 1024 * 1024 * 1024), "36 GB");
        assert_eq!(age_text(42), "42 s");
        assert_eq!(age_text(125), "2 min");
        assert_eq!(age_text(3 * 3600 + 59), "3 h");
        assert_eq!(age_text(5 * 86400), "5 d");
        const G: u64 = 1024 * 1024 * 1024;
        assert_eq!(ram_text(18 * G + G / 5, 36 * G), "RAM 18/36 GB");
        assert_eq!(ram_text(G / 2, 8 * G), format!("RAM 0{dp}5/8 GB"));
    }

    #[test]
    fn name_matches_first() {
        let row = |pid, name: &str, command: &str| ProcRow {
            proc: Proc {
                pid,
                name: name.into(),
                command: command.into(),
                app: None,
                cwd: None,
                ancestors: Vec::new(),
                cpu: 0.0,
                mem: 0,
                started: SystemTime::UNIX_EPOCH,
                suspended: false,
                system: false,
                ports: Vec::new(),
            },
            pane: None,
            project: String::new(),
        };
        let rows = [
            row(1, "zsh", "nodemon server.js"),
            row(2, "Code Helper (Node)", "code"),
            row(3, "node", "node server.js"),
            row(4, "Safari", "safari"),
        ];
        let needle = "node";
        let mut shown: Vec<&ProcRow> = rows.iter().filter(|p| matches(p, needle)).collect();
        shown.sort_by_cached_key(|p| rank(p, needle));
        assert_eq!(shown.iter().map(|p| p.proc.pid).collect::<Vec<_>>(), [3, 2, 1]);
    }

    #[test]
    fn columns_drop_when_narrow() {
        let wide = Cols::fit(0.0, 60.0, 1.0);
        assert!(wide.mem.is_some() && wide.time.is_some());
        assert_eq!(wide.time, Some(60.0));
        assert_eq!(wide.cpu, 60.0 - (TIME_W + COL_GAP) - (MEM_W + COL_GAP));
        let mid = Cols::fit(0.0, 36.0, 1.0);
        assert!(mid.mem.is_some() && mid.time.is_none());
        let narrow = Cols::fit(0.0, 20.0, 1.0);
        assert!(narrow.mem.is_none() && narrow.time.is_none() && narrow.cpu == 20.0);
    }
}
