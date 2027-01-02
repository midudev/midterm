//! Processes pane view: lists user processes with CPU, memory, and uptime, sortable by column,
//! filtered as you type (without opening a separate search box), and stoppable with ⌘⌫.

use std::time::SystemTime;

use super::*;
use crate::procs::{self, Pressure, Proc};

/// A process along with the midterm pane that spawned it, if any.
pub struct ProcRow<'a> {
    pub proc: &'a Proc,
    pub pane: Option<usize>,
    /// Abbreviated working directory of the process (`~/Dev/app`).
    pub project: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Cpu,
    Mem,
    /// Most recently started processes first.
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

/// State specific to the processes pane.
#[derive(Default)]
pub(super) struct ProcView {
    pub(super) sort: Sort,
    /// Current search filter text.
    pub(super) filter: String,
    /// Filter changed: auto-select the best match on draw so ⏎ and ⌘⌫ target it.
    pick: bool,
}

/// Right-hand columns (CPU, memory, and uptime): right edge of each column that fits.
struct Cols {
    cpu: f32,
    mem: Option<f32>,
    time: Option<f32>,
    /// Right boundary for left-side text.
    text_end: f32,
}

const CPU_W: f32 = 6.0;
const MEM_W: f32 = 7.0;
const TIME_W: f32 = 6.0;
const COL_GAP: f32 = 2.0;

impl Cols {
    /// Drops uptime first and then memory on narrow widths, keeping at least 16 columns for the
    /// process name.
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
    /// Keys specific to the processes pane: typed text goes directly to the filter. Returns `None`
    /// for keys shared across all smart panes (arrow navigation, ⏎ to jump to pane, `Esc` to
    /// unfocus, etc.).
    pub(super) fn procs_key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Option<Intent> {
        let v = &mut self.procs;
        match &ev.logical_key {
            // If filter is non-empty, `Esc` clears it; otherwise fall back to standard unfocus.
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
                // Leading whitespace does not start a search.
                Some(t) if t.trim().is_empty() && v.filter.is_empty() => return Some(Intent::None),
                Some(t) if !t.is_empty() && !t.chars().any(char::is_control) => v.filter.push_str(t),
                _ => return None,
            },
        }
        // Best match goes to the top and gets selected.
        v.pick = !v.filter.is_empty();
        self.scroll = 0.0;
        Some(Intent::Redraw)
    }

    /// ⌘-shortcuts for the processes pane: ⌘⌫ stops the selected process (⇧⌘⌫ kills it
    /// immediately; pressing again while stopping also force-kills). Returns `None` if unhandled.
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

    /// Header click: sort by the clicked column. Clicking the filter only needs pane focus, which
    /// the click itself already grants.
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
        // Scroll and wheel events apply only to the list; the header stays pinned.
        self.body = list;

        let needle = self.procs.filter.to_lowercase();
        let mut shown: Vec<&ProcRow> = data.procs.iter().filter(|p| matches(p, &needle)).collect();
        sort_rows(&mut shown, self.procs.sort);
        if !needle.is_empty() {
            // Name matches come first; within each tier, preserve the active sort (stable).
            crate::sort::by_cached_key(&mut shown, |p| rank(p, &needle));
        }
        if std::mem::take(&mut self.procs.pick) {
            if let Some(p) = shown.first() {
                self.selected = Some(RowKey::Proc(p.proc.pid));
            }
        }

        // Same UI font layout as agents and ports: process name on top, details in small text
        // below, and metrics vertically centered in the row.
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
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
            let pr = p.proc;
            let r = Rect::new(list.x, y, list.w, h);
            let selected = self.selected == Some(RowKey::Proc(pr.pid));
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Button(j, _)) if j == i);
            row_background(ctx, r, selected, hovered, focused);
            self.hits.push((clip(r, list), Hit::Row(i)));
            let line1 = y + pad_v;
            let line2 = line1 + ui.h + sub_gap;
            // Dim rows while stopping; macOS system processes are always slightly dimmed.
            let stopping = data.stopping.contains(&pr.pid);
            let fade = if stopping {
                0.5
            } else if pr.system {
                0.3
            } else {
                0.0
            };
            let faded = |c: Color| c.mix(theme.bg, fade);

            // Right-aligned and vertically centered: "Stopping…" or, when hovered or selected,
            // action buttons that replace any columns they overlap.
            let mid = y + h / 2.0;
            let mut actions: Option<f32> = None;
            if stopping {
                let label = t(S::SmartStopping);
                let lx = (right_edge - ctx.text_width_in(label, font::UI | font::SMALL)).round();
                ctx.text(L_TERM, lx, (mid - small.h / 2.0).round(), label, theme.error, font::UI | font::SMALL);
                let size = (ch * 0.62).round();
                let sx = lx - cw * 0.7 - size / 2.0;
                crate::draw::draw_spinner(ctx, L_TERM, sx, mid, size, data.spin, theme.error);
                actions = Some(sx - size / 2.0);
            } else if hovered || (selected && focused) {
                let mut buttons: Vec<(Btn, Icon)> = Vec::new();
                if !procs::protected(pr) {
                    buttons.push((Btn::Kill, Icon::Trash));
                }
                if p.pane.is_some() {
                    buttons.push((Btn::Go, Icon::ArrowRight));
                }
                let by = (mid - bs / 2.0).round();
                let mut bx = right_edge;
                for (b, icon) in buttons {
                    bx -= bs;
                    let br = Rect::new(bx, by, bs, bs);
                    let over = self.hover == Some(Hit::Button(i, b));
                    let tint = (b == Btn::Kill).then_some(theme.error);
                    icon_button(ctx, L_TERM, br, icon, over, tint, 0.55);
                    self.hits.push((clip(br, list), Hit::Button(i, b)));
                    actions = Some(bx);
                    bx -= (3.0 * s).round();
                }
            }
            let free = |right: f32| actions.is_none_or(|ax| right + cw * 0.5 <= ax);
            let text_end = actions.map_or(cols.text_end, |ax| cols.text_end.min(ax - cw));

            // CPU, memory, and uptime, vertically centered in the row.
            let vy = (mid - ui.h / 2.0).round();
            if free(cols.cpu) {
                right_text(ctx, cols.cpu, vy, &cpu_text(pr.cpu), faded(cpu_color(theme, pr.cpu)));
            }
            if let Some(x) = cols.mem.filter(|&x| free(x)) {
                right_text(ctx, x, vy, &bytes_text(pr.mem), faded(theme.fg));
            }
            if let Some(x) = cols.time.filter(|&x| free(x)) {
                let age = now.duration_since(pr.started).unwrap_or_default();
                right_text(ctx, x, vy, &agentstatus::duration(age), faded(theme.muted));
            }

            // Line 1: process name, suspended tag, and listening ports.
            let name = ctx.fit(&pr.name, (text_end - tx).max(cw), font::UI | font::BOLD);
            let mut x = ctx.text(L_TERM, tx, line1, &name, faded(theme.fg), font::UI | font::BOLD);
            let mut tags: Vec<(String, Color)> = Vec::new();
            if pr.suspended {
                tags.push((t(S::SmartProcSuspended).to_string(), theme.ansi[3]));
            }
            tags.extend(pr.ports.iter().take(2).map(|port| (format!(":{port}"), theme.accent)));
            if pr.ports.len() > 2 {
                tags.push((format!("+{}", pr.ports.len() - 2), theme.muted));
            }
            for (tag, color) in tags {
                if x + cw + ctx.text_width_in(&tag, font::UI) > text_end {
                    break;
                }
                x = ctx.text(L_TERM, x + cw, line1, &tag, faded(color), font::UI);
            }

            // Line 2: app or command plus directory; fades out before the columns if too long.
            // The originating tab is not named here since the arrow button jumps to it.
            let detail = detail(p);
            ctx.text_fade(
                L_TERM,
                tx,
                text_end.max(tx + cw),
                line2,
                &detail,
                faded(theme.muted),
                font::UI | font::SMALL,
            );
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

    /// Sticky header: search filter (or total process count) and clickable sort columns.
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

        // Left side, search box: magnifying glass and filter text (or total count placeholder).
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
            // Fall back to plain "Search…" if the count placeholder does not fit.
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

/// Title bar summary: host CPU usage and memory usage (colored under memory pressure).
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
    let pr = p.proc;
    let has = |s: &str| s.to_lowercase().contains(needle);
    has(&pr.name)
        || has(&pr.command)
        || pr.app.as_deref().is_some_and(has)
        || has(&p.project)
        || pr.pid.to_string().starts_with(needle)
        || pr.ports.iter().any(|port| format!(":{port}").contains(needle))
}

/// Name match rank: 0 if the name starts with the query, 1 if the name (or app) contains it,
/// and 2 if it only matched by command, directory, PID, or port.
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
        // Rounded to tenths so nearly equal processes do not jump around on every sample.
        Sort::Cpu => crate::sort::by(v, |a, b| {
            let tenths = |p: &ProcRow| (p.proc.cpu * 10.0).round() as i64;
            tenths(b).cmp(&tenths(a)).then(b.proc.mem.cmp(&a.proc.mem))
        }),
        Sort::Mem => crate::sort::by_key(v, |p| std::cmp::Reverse(p.proc.mem)),
        Sort::Recent => crate::sort::by_key(v, |p| std::cmp::Reverse(p.proc.started)),
    }
}

/// App name (for helper processes) or command if it adds info beyond the name, plus its directory.
fn detail(p: &ProcRow) -> String {
    let pr = p.proc;
    let what = match &pr.app {
        Some(app) if *app != pr.name => app.as_str(),
        _ if pr.command.trim_start_matches('-') != pr.name => pr.command.as_str(),
        _ => "",
    };
    [what, p.project.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn right_text(ctx: &mut Ctx, right: f32, y: f32, text: &str, color: Color) {
    let x = (right - ctx.text_width_in(text, font::UI)).round();
    ctx.text(L_TERM, x, y, text, color, font::UI);
}

/// Vertical intersection of `r` with `area`, so a row partially covered by the header does not
/// steal its clicks.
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

/// One decimal place below 10% (like Activity Monitor), whole percent above.
fn cpu_text(cpu: f32) -> String {
    if cpu < 9.95 {
        format!("{} %", decimal(cpu.max(0.0) as f64, 1))
    } else {
        format!("{} %", cpu.round() as u32)
    }
}

/// Size in base-1024 units, matching Activity Monitor (which also labels them KB, MB, GB).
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

/// Compact host memory string: "RAM 18/36 GB". Whole base-1024 GB, or one decimal below 1 GB
/// so "RAM 0/8 GB" is avoided.
fn ram_text(used: u64, total: u64) -> String {
    const G: f64 = 1024.0 * 1024.0 * 1024.0;
    let (used, total) = (used as f64 / G, total as f64 / G);
    let used = if used < 1.0 { decimal(used, 1) } else { decimal(used, 0) };
    tf(S::SmartProcsMem, &[&used, &decimal(total, 0)])
}

/// Formats a number with `places` decimals using the locale's decimal separator, stripping ".0".
fn decimal(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    let s = s.strip_suffix(".0").unwrap_or(&s).to_string();
    s.replace('.', t(S::DecimalPoint))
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
        const G: u64 = 1024 * 1024 * 1024;
        assert_eq!(ram_text(18 * G + G / 5, 36 * G), "RAM 18/36 GB");
        assert_eq!(ram_text(G / 2, 8 * G), format!("RAM 0{dp}5/8 GB"));
    }

    #[test]
    fn name_matches_first() {
        let proc = |pid, name: &str, command: &str| Proc {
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
        };
        let procs = [
            proc(1, "zsh", "nodemon server.js"),
            proc(2, "Code Helper (Node)", "code"),
            proc(3, "node", "node server.js"),
            proc(4, "Safari", "safari"),
        ];
        let rows = procs.each_ref().map(|proc| ProcRow { proc, pane: None, project: String::new() });
        let needle = "node";
        let mut shown: Vec<&ProcRow> = rows.iter().filter(|p| matches(p, needle)).collect();
        crate::sort::by_cached_key(&mut shown, |p| rank(p, needle));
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
