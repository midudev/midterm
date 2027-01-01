//! Asistencia del editor. La lista local responde en la misma pulsación. El análisis puede
//! afinarla después, salvo si el usuario ya se está desplazando por ella.
use super::*;
use crate::analysis::{self, Problem, Report, Worker};

#[derive(Default)]
pub(super) struct Code {
    worker: Option<Worker>,
    revision: u64,
    pub(super) problems: Vec<Problem>,
    words: Vec<String>,
    menu: Option<Menu>,
    pub(super) detail: Option<Pos>,
    pub(super) redact: bool,
}

struct Menu {
    range: Range<usize>,
    prefix: String,
    items: Vec<(String, String)>,
    selected: usize,
    navigated: bool,
}

impl Code {
    pub(super) fn dismiss(&mut self) {
        self.menu = None;
        self.detail = None;
    }

    pub(super) fn changed(&mut self, file: &FilePage, e: &Edit, offer: bool) {
        self.dismiss();
        self.problems.clear();
        if offer && !self.redact {
            self.menu = suggest(file, e, &self.words, false);
        }
        self.revision += 1;
    }

    pub(super) fn visible(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| !m.items.is_empty())
    }

    pub(super) fn step(&mut self, delta: isize) {
        if let Some(menu) = self.menu.as_mut().filter(|m| !m.items.is_empty()) {
            menu.selected = (menu.selected as isize + delta).rem_euclid(menu.items.len() as isize) as usize;
            menu.navigated = true;
        }
    }
}

fn src(file: &FilePage) -> Option<&crate::source::Source> {
    file.content.as_ref()?.as_ref().ok()
}

fn token_at(file: &FilePage, e: &Edit) -> Tok {
    let line = e.line(e.cur.line);
    if line.len() > 16384 {
        return Tok::Plain;
    }
    let mut tokens = Vec::new();
    let state = src(file).map_or(syntax::NORMAL, |s| s.state(e.cur.line as u32 + 1));
    syntax::highlight(file.lang, line, state, &mut tokens);
    tokens.into_iter().find(|&(end, _)| end as usize >= e.cur.col).map_or(Tok::Plain, |(_, k)| k)
}

fn builtins(lang: &Lang, receiver: Option<&str>) -> &'static str {
    match (lang.name,receiver) {
        ("javascript",Some("console")) => "log error warn info debug table time timeEnd trace assert dir group groupEnd",
        ("javascript",Some("document")) => "querySelector querySelectorAll getElementById createElement addEventListener body head title",
        ("javascript",Some("Math")) => "abs floor ceil round random min max sin cos sqrt PI pow",
        ("javascript",Some("JSON")) => "parse stringify",
        ("javascript",Some("Object")) => "keys values entries assign create freeze fromEntries hasOwn",
        ("javascript",Some("Array")) => "from isArray of",
        ("javascript",None) => "console document window fetch setTimeout clearTimeout setInterval clearInterval addEventListener Promise Math JSON Object Array String Number Date Map Set Error Symbol RegExp URL URLSearchParams localStorage navigator",
        ("rust",None) => "println! format! vec! assert! dbg! todo! Some None Ok Err String Option Result Vec Box HashMap",
        ("rust",Some(_)) => "iter into_iter map collect filter enumerate len is_empty clone to_string unwrap unwrap_or push",
        ("python",None) => "print range len enumerate zip input isinstance open str int list tuple dict set float bool super sorted sum min max",
        ("html",_) => "div span section main article aside nav header footer button form input label select option textarea a img picture video ul li ol html head title meta link body style script h1 h2 h3 p table class id href src alt type name value role",
        ("css",_) => "display position color background background-color border border-radius margin padding width height gap grid-template-columns flex align-items justify-content font-family font-size font-weight line-height transform transition opacity overflow box-shadow",
        _ => "",
    }
}

fn suggest(file: &FilePage, e: &Edit, words: &[String], manual: bool) -> Option<Menu> {
    let lang = file.lang;
    let line = e.line(e.cur.line);
    if !lang.code()
        || e.selection().is_some()
        || line.len() > 16384
        || matches!(token_at(file, e), Tok::Comment | Tok::Str)
    {
        return None;
    }
    let left = &line[..e.cur.col];
    let prefix = left.rsplit(|c| !lang.ident(c)).next()?;
    let start = left.len() - prefix.len();
    let before = &line[..start];
    let receiver = before.strip_suffix('.').and_then(|s| s.rsplit(|c| !lang.ident(c)).next());
    let tag = lang.name == "html" && before.ends_with('<');
    if !manual && receiver.is_none() && !tag && prefix.chars().count() < 2 {
        return None;
    }
    if prefix.starts_with(|c: char| c.is_numeric()) || prefix.len() > 96 {
        return None;
    }
    let end = if prefix.is_empty() {
        e.cur.col
    } else {
        e.cur.col + line[e.cur.col..].find(|c| !lang.ident(c)).unwrap_or(line.len() - e.cur.col)
    };
    let mut items = Vec::new();
    let lower = prefix.to_lowercase();
    let mut add = |word: &str, kind: &str| {
        if items.len() < 64
            && word != prefix
            && (word.starts_with(prefix) || word.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(&lower)))
            && !items.iter().any(|(s, _): &(String, String)| s == word)
        {
            items.push((word.to_owned(), kind.to_owned()));
        }
    };
    for word in builtins(lang, receiver).split_whitespace() {
        add(word, if receiver.is_some() { "method" } else { "built-in" });
    }
    if receiver.is_none() {
        for word in lang.words() {
            add(word, "keyword");
        }
    }
    for word in words {
        add(word, "local");
    }
    crate::sort::by_key(&mut items, |(name, kind)| (!name.starts_with(prefix), kind == "local"));
    Some(Menu { range: start..end, prefix: prefix.into(), items, selected: 0, navigated: false })
}

impl DiffView {
    pub fn start_analysis(&mut self, proxy: winit::event_loop::EventLoopProxy<crate::pane::UserEvent>) {
        let Some(file) = &self.file else { return };
        if self.edit.is_none() || !file.lang.code() || src(file).is_none_or(|s| s.text().len() > analysis::LIMIT) {
            return;
        }
        self.code.worker = Worker::new(file.path.clone(), self.gen, proxy);
        self.request_analysis();
    }

    pub(super) fn request_analysis(&self) {
        let Some(worker) = &self.code.worker else { return };
        let Some(source) = self.file.as_ref().and_then(src) else { return };
        let cursor = self.code.menu.as_ref().and(self.edit.as_ref()).map(|e| (e.cur.line, e.cur.col));
        worker.update(self.code.revision, source.text(), cursor);
    }

    pub fn analyzed(&mut self, revision: u64, report: Report) -> bool {
        if revision != self.code.revision {
            return false;
        }
        self.code.problems = report.problems;
        if let Some(e) = &self.edit {
            // Algunos analizadores sitúan un cierre ausente después del último salto.
            for p in &mut self.code.problems {
                if p.line >= e.lines() {
                    p.line = e.lines() - 1;
                    p.col = e.line(p.line).len();
                    p.end = p.col + 1;
                }
            }
        }
        self.code.words = report.words;
        if let Some(m) = self.code.menu.as_mut().filter(|m| !m.navigated) {
            if let Some(mut items) = report.completions {
                items.retain(|(s, _)| *s != m.prefix);
                m.items = items;
            } else if let (Some(file), Some(e)) = (&self.file, &self.edit) {
                self.code.menu = suggest(file, e, &self.code.words, true);
            }
        }
        true
    }

    pub(super) fn suggestions(&mut self) -> Intent {
        if let (Some(file), Some(e)) = (&self.file, &self.edit) {
            if !self.code.redact {
                self.code.menu = suggest(file, e, &self.code.words, true);
                if self.code.menu.is_some() {
                    self.code.revision += 1;
                    self.request_analysis();
                }
            }
        }
        Intent::Redraw
    }

    pub(super) fn accept(&mut self, index: Option<usize>) -> Intent {
        let (Some(menu), Some(e)) = (self.code.menu.take(), self.edit.as_mut()) else { return Intent::None };
        let Some((word, _)) = menu.items.get(index.unwrap_or(menu.selected)) else { return Intent::None };
        if e.line(e.cur.line).get(menu.range.start..e.cur.col) != Some(menu.prefix.as_str()) || e.selection().is_some()
        {
            return Intent::Redraw;
        }
        e.complete(menu.range.start, menu.range.end, word);
        self.page_edited(false);
        Intent::Redraw
    }

    pub(super) fn problem(&mut self, back: bool) -> Intent {
        self.code.dismiss();
        let problems = &self.code.problems;
        let Some(e) = self.edit.as_mut().filter(|_| !problems.is_empty()) else { return Intent::None };
        let pos = |p: &Problem| e.clamp(Pos::new(p.line, p.col));
        let p = if back {
            problems.iter().rev().find(|p| pos(p) < e.cur).unwrap_or(problems.last().unwrap())
        } else {
            problems.iter().find(|p| pos(p) > e.cur).unwrap_or(&problems[0])
        };
        e.place(pos(p), false);
        self.code.detail = Some(e.cur);
        self.reveal_page();
        Intent::Redraw
    }

    pub(super) fn type_code(&mut self, text: &str) -> Intent {
        let keep = self.keep();
        let Some(e) = self.edit.as_mut() else { return Intent::None };
        let mut offer = false;
        if let Some(file) = self.file.as_ref().filter(|f| f.lang.code() && text.chars().count() == 1) {
            let c = text.chars().next().unwrap();
            let next = e.line(e.cur.line)[e.cur.col..].chars().next();
            let prev = e.line(e.cur.line)[..e.cur.col].chars().next_back();
            let selection = e.selection().is_some();
            let close = match c {
                '(' => Some(')'),
                '[' => Some(']'),
                '{' => Some('}'),
                '"' => Some(c),
                '\'' if file.lang.name != "rust" => Some(c),
                '`' if file.lang.name == "javascript" => Some(c),
                _ => None,
            };
            let quote = close == Some(c);
            if !selection && next == Some(c) && (quote || ")]}".contains(c)) && prev != Some('\\') {
                e.motion(Motion::Right, false);
            } else if let Some(end) = close.filter(|_| {
                selection
                    || (next.is_none_or(|n| n.is_whitespace() || ")]},;:".contains(n))
                        && (!quote || prev.is_none_or(|p| !file.lang.ident(p) && p != '\\'))
                        && (e.cur.col == 0 || !matches!(token_at(file, e), Tok::Str | Tok::Comment)))
            }) {
                e.surround(c, end);
            } else {
                e.insert(text);
                offer = file.lang.ident(c) || c == '.' || c == '<';
            }
        } else {
            e.insert(text);
            offer = !text.is_empty()
                && text.len() <= 96
                && self.file.as_ref().is_some_and(|f| text.chars().last().is_some_and(|c| f.lang.ident(c) || c == '.'));
        }
        if offer && self.is_page() {
            self.page_edited(true);
        } else {
            self.edited(keep);
        }
        Intent::Redraw
    }

    pub(super) fn erase_pair(&mut self) -> bool {
        let Some(e) = self.edit.as_mut().filter(|e| e.selection().is_none() && e.cur.col > 0) else { return false };
        if !self.file.as_ref().is_some_and(|f| f.lang.code()) {
            return false;
        }
        let s = e.line(e.cur.line).as_bytes();
        if matches!(s.get(e.cur.col - 1..=e.cur.col), Some(b"()" | b"[]" | b"{}" | b"\"\"" | b"''" | b"``")) {
            e.erase_pair();
            true
        } else {
            false
        }
    }
}
impl DiffView {
    /// Mensaje completo al señalar la fila o saltar con F8, aunque la línea llegue al borde.
    pub(super) fn draw_problem(&self, ctx: &mut Ctx, pal: &Pal) {
        if ctx.redact || self.finding() || self.code.visible() || !self.focused {
            return;
        }
        let Some(e) = &self.edit else { return };
        let at = if let Some(p) = self.code.detail {
            p
        } else if let Some(Hit::Code(_, n)) = self.hover {
            Pos::new(n as usize - 1, 0)
        } else {
            return;
        };
        let problems = self.code.on_line(at.line);
        let Some(problem) = problems.iter().min_by_key(|p| p.col.abs_diff(at.col)) else { return };
        let g = self.page_geom();
        let b = self.body;
        let (cw, ch) = self.cell;
        let top = b.y + (at.line as f32 - self.scroll) * ch;
        let sm = font::UI | font::SMALL;
        let text = e.line(at.line);
        let room =
            g.clip - g.code_x - (diffedit::display_col(text, text.len()) as f32 + 3.0 - self.hscroll.floor()) * cw;
        if top < b.y
            || top + ch > b.y + b.h
            || b.w < 18.0 * cw
            || (room > ctx.text_width_in(&problem.message, sm) && problems.len() == 1)
        {
            return;
        }
        let below = b.y + b.h - top - ch;
        let above = top - b.y;
        let max = (((below.max(above) - cw * 2.0) / ch).floor() as usize).min(6);
        if max == 0 {
            return;
        }
        let width = (b.w - 4.0 * cw).min(58.0 * cw);
        let mut lines = crate::smart::wrap_fit(ctx, &problem.message, width, sm, max);
        for other in problems {
            if other.message != problem.message && lines.len() < max {
                lines.extend(crate::smart::wrap_fit(ctx, &other.message, width, sm, max - lines.len()));
            }
        }
        let h = lines.len() as f32 * ch + cw;
        let w = lines.iter().map(|l| ctx.text_width_in(l, sm)).fold(0.0, f32::max) + 2.0 * cw;
        let x = (g.code_x - cw).min(b.x + b.w - w - cw);
        let y = if below >= h + cw { top + ch + cw * 0.5 } else { top - h - cw * 0.5 };
        let s = ctx.scale;
        ctx.rounded(L_PANE_UI, Rect::new(x, y, w, h), 5.0 * s, pal.bg.mix(pal.del, 0.5));
        ctx.rounded(L_PANE_UI, Rect::new(x + s, y + s, w - 2.0 * s, h - 2.0 * s), 4.0 * s, pal.bg.mix(pal.del, 0.06));
        for (i, line) in lines.iter().enumerate() {
            let ty = y + cw * 0.5 + i as f32 * ch + (ch - ctx.fonts.cell(sm).h) / 2.0;
            ctx.text(L_PANE_UI, x + cw, ty.round(), line, pal.fg, sm);
        }
    }

    pub(super) fn draw_suggestions(&mut self, ctx: &mut Ctx, pal: &Pal, caret: Option<(f32, f32)>) {
        let (Some((cx, cy)), Some(m)) = (caret, self.code.menu.as_ref().filter(|m| !m.items.is_empty())) else {
            return;
        };
        let (cw, ch, s) = (self.cell.0, self.cell.1, ctx.scale);
        let b = self.body;
        if !b.contains(cx, cy) || b.w < 16.0 * cw {
            return;
        }
        let pad = (4.0 * s).round();
        let rh = (1.34 * ch).round();
        let below = b.y + b.h - cy - ch;
        let above = cy - b.y - if self.find.is_some() { 2.5 * ch } else { 0.0 };
        let count = (((above.max(below) - 3.0 * pad) / rh).floor() as usize).min(8).min(m.items.len());
        if count == 0 {
            return;
        }
        let first = m.selected.saturating_sub(count - 1);
        let shown = &m.items[first..first + count];
        let widest = shown.iter().map(|(name, _)| ctx.text_width(name)).fold(0.0, f32::max);
        let w = (widest + 16.0 * cw).clamp(28.0 * cw, 48.0 * cw).min(b.w - 2.0 * pad);
        let h = count as f32 * rh + 2.0 * pad;
        let x = (cx - ctx.text_width(&m.prefix) - 3.0 * cw).max(b.x + pad).min(b.x + b.w - w - pad).round();
        let y = if below >= h + pad { cy + ch + pad } else { cy - h - pad };
        let bg = pal.bg.mix(pal.fg, if pal.dark { 0.065 } else { 0.02 });
        let edge = pal.bg.mix(pal.fg, 0.2);
        let r = 6.0 * s;
        ctx.rounded(L_PANE_UI, Rect::new(x - s, y, w + 2.0 * s, h + 3.0 * s), r, Color([0.0, 0.0, 0.0, 0.16]));
        ctx.rounded(L_PANE_UI, Rect::new(x, y, w, h), r, edge);
        ctx.rounded(L_PANE_UI, Rect::new(x + s, y + s, w - 2.0 * s, h - 2.0 * s), r - s, bg);
        let sm = font::UI | font::SMALL;
        for (i, (name, kind)) in shown.iter().enumerate() {
            let item = Hit::Suggestion(first + i);
            let row = Rect::new(x + pad, y + pad + i as f32 * rh, w - 2.0 * pad, rh);
            self.hits.push((row, item));
            let mid = row.y + rh / 2.0;
            let ty = (mid - ch / 2.0).round();
            if first + i == m.selected {
                ctx.rounded(L_PANE_UI, row, 3.0 * s, pal.accent.alpha(0.23));
            } else if self.hover == Some(item) {
                ctx.rounded(L_PANE_UI, row, 3.0 * s, pal.hover);
            }
            let (mark, color) = match kind.as_str() {
                "method" | "function" => ("ƒ", pal.accent),
                "keyword" => ("K", ctx.theme.ansi[5]),
                "property" | "getter" => ("P", pal.add),
                "class" | "interface" | "type" => ("T", pal.modified),
                _ => ("v", pal.muted),
            };
            ctx.text(L_PANE_UI, x + cw, ty, mark, color, font::BOLD);
            let label_x = x + 3.0 * cw;
            let name = ctx.fit(name, w - 5.0 * cw, font::REGULAR);
            let split = name.char_indices().nth(m.prefix.chars().count()).map_or(name.len(), |(i, _)| i);
            let at = ctx.text(L_PANE_UI, label_x, ty, &name[..split], pal.accent, font::BOLD);
            let end = ctx.text(L_PANE_UI, at, ty, &name[split..], pal.fg, font::REGULAR);
            let kx = x + w - 1.5 * cw - ctx.text_width_in(kind, sm);
            if kx > end + cw {
                ctx.text(L_PANE_UI, kx, (mid - ctx.fonts.cell(sm).h / 2.0).round(), kind, pal.muted, sm);
            }
        }
        if count < m.items.len() {
            let unit = rh * count as f32 / m.items.len() as f32;
            ctx.rounded(
                L_PANE_UI,
                Rect::new(x + w - pad, y + pad + unit * first as f32, 2.0 * s, unit * count as f32),
                s,
                pal.muted,
            );
        }
    }

    pub(super) fn draw_code_footer(&mut self, ctx: &mut Ctx, pal: &Pal, r: Rect) {
        let (Some(e), Some(file)) = (&self.edit, &self.file) else { return };
        let cw = self.cell.0;
        let mid = r.y + r.h / 2.0;
        let sm = font::UI | font::SMALL;
        let ty = (mid - ctx.fonts.cell(sm).h / 2.0).round();
        let mut x = r.x + 1.5 * cw;
        let mut end = r.x + r.w - 1.5 * cw;
        let col = diffedit::display_col(e.line(e.cur.line), e.cur.col);
        let pos = format!("{}:{}", e.cur.line + 1, col + 1);
        let lang =
            file.path.extension().and_then(|s| s.to_str()).and_then(crate::peek::lang_name).unwrap_or(file.lang.name);
        for label in [pos.as_str(), lang] {
            let w = ctx.text_width_in(label, sm);
            if end - w < x + 24.0 * cw {
                break;
            }
            ctx.text(L_UI, end - w, ty, label, pal.muted, sm);
            end -= w + 2.0 * cw;
        }
        let items = [
            (
                if cfg!(any(windows, target_os = "linux")) { "ctrl Z" } else { "⌘Z" },
                S::DiffUndo,
                Hit::Undo,
                e.can_undo(),
            ),
            (
                if cfg!(any(windows, target_os = "linux")) { "ctrl ⇧ Z" } else { "⇧⌘Z" },
                S::DiffRedo,
                Hit::Redo,
                e.can_redo(),
            ),
            ("⌃space", S::CodeSuggest, Hit::Suggest, file.lang.code() && !ctx.redact),
            ("⌘S", S::DiffSave, Hit::Save, e.dirty()),
            ("⌘F", S::DiffFind, Hit::Search, true),
        ];
        for (keys, label, hit, enabled) in items {
            if hit == Hit::Suggest && !enabled {
                continue;
            }
            let key_w = ctx.keys_width_in(keys, font::SMALL);
            let label = i18n::t(label);
            let w = key_w + 0.65 * cw + ctx.text_width_in(label, sm);
            if x + w > end {
                break;
            }
            let area = Rect::new(x - cw * 0.5, r.y + ctx.scale, w + cw, r.h - ctx.scale);
            if enabled {
                self.hits.push((area, hit));
                if self.hover == Some(hit) {
                    ctx.rounded(L_UI, area, 4.0 * ctx.scale, pal.hover);
                }
            }
            let color = if enabled { pal.fg } else { pal.muted.mix(pal.bg, 0.2) };
            ctx.keys_in(L_UI, keys, x + key_w, mid, pal.bg, color, font::SMALL);
            ctx.text(L_UI, x + key_w + 0.65 * cw, ty, label, color, sm);
            x += w + 1.8 * cw;
        }
    }
}

impl Code {
    pub(super) fn on_line(&self, line: usize) -> &[Problem] {
        let start = self.problems.partition_point(|p| p.line < line);
        let tail = &self.problems[start..];
        &tail[..tail.partition_point(|p| p.line == line)]
    }
}

pub(super) fn decorations(
    ctx: &mut Ctx,
    g: &Geom,
    (y, hs): (f32, usize),
    text: &str,
    unit: usize,
    problems: &[Problem],
) {
    let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale.round().max(1.0));
    let x_of = |col: usize| g.code_x + (col as f32 - hs as f32) * cw;
    let indent = diffedit::display_col(text, text.len() - text.trim_start_matches([' ', '\t']).len());
    for col in (0..indent).step_by(unit).skip(hs / unit) {
        let x = x_of(col);
        if x >= g.clip {
            break;
        }
        if x >= g.code_x {
            ctx.frame.rect(L_TERM, x, y, s, ch, ctx.theme.fg.alpha(0.095));
        }
    }
    let Some(first) = problems.first() else { return };
    let red = ctx.theme.error;
    ctx.frame.rect(L_TERM, g.inner_x + 3.0 * s, y + s, 2.0 * s, ch - 2.0 * s, red);
    for p in problems {
        let col = diffedit::display_col(text, p.col);
        let end = diffedit::display_col(text, p.end).max(col + 1);
        let mut x = x_of(col).max(g.code_x);
        let right = x_of(end).min(g.clip);
        let mut high = false;
        while x < right {
            ctx.frame.rect(L_DECOR, x, y + ch - if high { 3.0 * s } else { 2.0 * s }, (2.0 * s).min(right - x), s, red);
            x += 2.0 * s;
            high = !high;
        }
    }
    if ctx.redact {
        return;
    }
    let x = x_of(diffedit::display_col(text, text.len()) + 3).max(g.code_x);
    let sm = font::UI | font::SMALL;
    if g.clip - x > 7.0 * cw {
        let msg = ctx.fit(&first.message, g.clip - x, sm);
        ctx.text(L_DECOR, x, (y + (ch - ctx.fonts.cell(sm).h) / 2.0).round(), &msg, red, sm);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;

    fn view(text: &str) -> DiffView {
        let path =
            std::env::temp_dir().join(format!("midterm-{}-{:?}.ts", std::process::id(), std::thread::current().id()));
        std::fs::write(&path, text).unwrap();
        let mut v = DiffView::for_source(0, path.clone(), None);
        v.source_loaded(Ok(Source::new(text.into(), syntax::detect("a.ts"))));
        std::fs::remove_file(path).unwrap();
        v
    }

    #[test]
    fn completion_and_history() {
        let mut v = view("");
        assert_eq!(v.total, 1.0);
        v.edit_text("console.");
        assert!(v.code.visible());
        v.code.step(1);
        assert!(v.analyzed(v.code.revision, Report { completions: Some(vec![]), ..Report::default() }));
        v.accept(None);
        assert_eq!(v.edit.as_ref().unwrap().line(0), "console.error");
        v.edit_cmd("z", false, None);
        assert_eq!(v.edit.as_ref().unwrap().line(0), "console.");
        assert!(!v.code.visible());
        v.edit_cmd("z", true, None);
        assert_eq!(v.edit.as_ref().unwrap().line(0), "console.error");
        v.edit_text("(");
        assert_eq!(v.edit.as_ref().unwrap().line(0), "console.error()");
        v.edit_text(")");
        assert_eq!(v.edit.as_ref().unwrap().cur.col, "console.error()".len());
    }

    #[test]
    fn completion_replaces_only_the_current_identifier() {
        let mut v = view("const valor = café.noX + 1");
        v.edit.as_mut().unwrap().cur = Pos::new(0, "const valor = café.no".len());
        v.suggestions();
        assert!(v.analyzed(
            v.code.revision,
            Report { completions: Some(vec![("nombre".into(), "property".into())]), ..Report::default() }
        ));
        v.accept(Some(0));
        assert_eq!(v.edit.as_ref().unwrap().line(0), "const valor = café.nombre + 1");
        v.edit_cmd("z", false, None);
        assert_eq!(v.edit.as_ref().unwrap().line(0), "const valor = café.noX + 1");
    }

    #[test]
    fn late_results_do_not_reopen_or_mark_changed_code() {
        let mut v = view("");
        v.edit_text("con");
        let revision = v.code.revision;
        v.code.dismiss();
        v.analyzed(revision, Report { completions: Some(vec![("console".into(), "var".into())]), ..Report::default() });
        assert!(!v.code.visible());
        v.edit_text("s");
        assert!(!v.analyzed(
            revision,
            Report {
                problems: vec![Problem { line: 0, col: 1, end: 3, message: "error".into() }],
                ..Report::default()
            }
        ));
        assert!(v.code.problems.is_empty());
        v.open_find();
        assert!(!v.code.visible());
    }

    #[test]
    fn no_suggestions_in_comments_strings_or_stream_mode() {
        for s in ["// con", "'con", "/* con"] {
            let mut v = view("");
            v.edit_text(s);
            assert!(!v.code.visible());
        }
        let mut v = view("");
        v.code.redact = true;
        v.edit_text("con");
        v.suggestions();
        assert!(!v.code.visible());
    }
}
