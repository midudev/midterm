//! Las conversaciones archivadas en la barra lateral (los datos están en `crate::archive`):
//! agrupadas por carpeta como los agentes, la más reciente arriba, con lo que se haya buscado.
//! Cada fila se recupera (clic, ⏎ o su botón) o se borra (su papelera, ⌫).

use std::collections::HashMap;
use std::time::Duration;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::archive::Entry;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::L_TERM;
use crate::smart;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Row(u64),
    Restore(u64),
    Delete(u64),
}

/// Lo que pide la lista.
#[derive(Debug, PartialEq)]
pub(super) enum Act {
    None,
    Redraw,
    Restore(u64),
    Forget(u64),
}

#[derive(Default)]
pub(super) struct List {
    scroll: f32,
    /// Hay que asegurarse de que la fila elegida se ve (tras moverse con el teclado).
    reveal: bool,
    selected: Option<u64>,
    hover: Option<Hit>,
    hits: Vec<(Rect, Hit)>,
    /// Las filas, en el orden en que se ven: su entrada, dónde empieza y su alto.
    rows: Vec<(u64, f32, f32)>,
    body: Rect,
    content_h: f32,
}

/// Las entradas que pasan la búsqueda, juntas las de cada carpeta: primero la carpeta con la
/// archivada más reciente y, dentro de cada una, de la más nueva a la más vieja.
fn grouped<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let key = |e: &'a Entry| e.cwd.as_deref().unwrap_or(e.project.as_str());
    let mut order: HashMap<&'a str, usize> = HashMap::new();
    let mut out: Vec<&'a Entry> = Vec::new();
    for e in entries.iter().filter(|e| e.matches(query)) {
        let n = order.len();
        order.entry(key(e)).or_insert(n);
        out.push(e);
    }
    crate::sort::by_cached_key(&mut out, |e| order[key(e)]);
    out
}

impl List {
    /// Vuelve arriba y sin fila elegida (ha cambiado lo que se busca o la vista).
    pub(super) fn reset(&mut self) {
        self.selected = None;
        self.scroll = 0.0;
    }

    fn select(&mut self, i: usize) -> Act {
        self.selected = self.rows.get(i).map(|r| r.0);
        self.reveal = true;
        Act::Redraw
    }

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Act {
        if mods.control_key() || mods.alt_key() {
            return Act::None;
        }
        let n = self.rows.len();
        let cur = self.selected.and_then(|id| self.rows.iter().position(|r| r.0 == id));
        let sel = cur.map(|i| self.rows[i].0);
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) if n > 0 => return self.select(cur.map_or(0, |i| (i + 1).min(n - 1))),
            Key::Named(NamedKey::ArrowUp) if n > 0 => return self.select(cur.map_or(n - 1, |i| i.saturating_sub(1))),
            Key::Named(NamedKey::Home) if n > 0 => return self.select(0),
            Key::Named(NamedKey::End) if n > 0 => return self.select(n - 1),
            Key::Named(NamedKey::PageDown) if n > 0 => return self.select(cur.map_or(0, |i| (i + 5).min(n - 1))),
            Key::Named(NamedKey::PageUp) if n > 0 => return self.select(cur.map_or(0, |i| i.saturating_sub(5))),
            Key::Named(NamedKey::Enter) => return sel.map_or(Act::None, Act::Restore),
            Key::Named(NamedKey::Backspace | NamedKey::Delete) => return sel.map_or(Act::None, Act::Forget),
            _ => {},
        }
        match ev.key_without_modifiers().as_ref() {
            Key::Character("j") if n > 0 => self.select(cur.map_or(0, |i| (i + 1).min(n - 1))),
            Key::Character("k") if n > 0 => self.select(cur.map_or(n - 1, |i| i.saturating_sub(1))),
            _ => Act::None,
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        // Los botones van detrás de su fila.
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    pub(super) fn press(&mut self, x: f32, y: f32) -> Act {
        match self.hit_at(x, y) {
            Some(Hit::Row(id) | Hit::Restore(id)) => {
                self.selected = Some(id);
                Act::Restore(id)
            },
            Some(Hit::Delete(id)) => Act::Forget(id),
            None => Act::Redraw,
        }
    }

    pub(super) fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.hit_at(x, y);
        let changed = hit != self.hover;
        self.hover = hit;
        (changed, if hit.is_some() { CursorIcon::Pointer } else { CursorIcon::Default })
    }

    pub(super) fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(super) fn wheel(&mut self, dy: f32) -> bool {
        let max = (self.content_h - self.body.h).max(0.0);
        let new = (self.scroll - dy).clamp(0.0, max);
        let moved = (new - self.scroll).abs() >= 0.5;
        self.scroll = new;
        moved
    }

    /// El botón de una fila bajo el ratón y qué hace (para su etiqueta).
    pub(super) fn tip(&self) -> Option<(Rect, &'static str)> {
        let hover = self.hover?;
        let label = match hover {
            Hit::Restore(_) => S::SideRestore,
            Hit::Delete(_) => S::SideDelete,
            Hit::Row(_) => return None,
        };
        self.hits.iter().find(|(_, h)| *h == hover).map(|(r, _)| (*r, t(label)))
    }

    /// Coloca el desplazamiento para que se vea la fila elegida y lo limita al contenido.
    fn settle_scroll(&mut self) {
        let max = (self.content_h - self.body.h).max(0.0);
        if std::mem::take(&mut self.reveal) {
            if let Some(&(_, top, h)) = self.selected.and_then(|id| self.rows.iter().find(|r| r.0 == id)) {
                if top < self.scroll {
                    self.scroll = top;
                } else if top + h > self.scroll + self.body.h {
                    self.scroll = top + h - self.body.h;
                }
            }
        }
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Dibuja la lista en `body`. `now`: segundos desde 1970.
    pub(super) fn draw(&mut self, ctx: &mut Ctx, body: Rect, focused: bool, entries: &[Entry], query: &str, now: u64) {
        self.hits.clear();
        self.rows.clear();
        self.body = body;
        if body.w <= 0.0 || body.h <= 0.0 {
            return;
        }
        if entries.is_empty() {
            self.content_h = 0.0;
            smart::center_text(ctx, body, t(S::SideNoArchived), Some(t(S::SideNoArchivedDetail)));
            return;
        }
        let shown = grouped(entries, query);
        if shown.is_empty() {
            self.content_h = 0.0;
            smart::center_text(ctx, body, t(S::SideNoArchivedMatches), None);
            return;
        }
        if self.selected.is_some_and(|id| !shown.iter().any(|e| e.id == id)) {
            self.selected = None;
        }

        // Las mismas medidas que la lista de agentes (`SmartPane::draw_agents`), con filas de una
        // línea, como las de los agentes parados.
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let pad_v = (ch * 0.35).round();
        let head_h = (ch * 2.0).round();
        let head_first = (small.h + ch * 0.95).round();
        let row_h = ui.h + 2.0 * pad_v;
        let mut headers: Vec<(f32, f32, &str)> = Vec::new();
        let mut top = (ch * 0.3).round();
        for (i, e) in shown.iter().enumerate() {
            let new_group = i == 0 || shown[i - 1].cwd != e.cwd || shown[i - 1].project != e.project;
            if new_group && !e.project.is_empty() {
                let hh = if headers.is_empty() { head_first } else { head_h };
                headers.push((top, hh, e.project.as_str()));
                top += hh;
            }
            self.rows.push((e.id, top, row_h));
            top += row_h;
        }
        self.content_h = top + (ch * 0.4).round();
        self.settle_scroll();

        let theme = ctx.theme;
        let pad = (cw * 1.5).round();
        let inset = (cw * 0.6).round();
        let logo_px = (ch * 1.05).round();
        let text_x0 = body.x + pad + logo_px + (cw * 1.2).round();
        let right_edge = body.x + body.w - pad;
        let bs = (ch * 1.45).round();
        let small_dy = (ui.baseline - small.baseline).round();
        let visible = |y: f32, h: f32| y + h > body.y && y < body.y + body.h;

        for (top, hh, name) in headers {
            let y = (body.y + top - self.scroll).round();
            if !visible(y, hh) {
                continue;
            }
            let ty = (y + hh - small.h - ch * 0.35).round();
            let name = ctx.fit(name, right_edge - body.x - pad, font::UI | font::SMALL);
            ctx.text(L_TERM, body.x + pad, ty, &name, theme.muted, font::UI | font::SMALL);
        }

        for i in 0..self.rows.len().min(shown.len()) {
            let e = shown[i];
            let (id, top, h) = self.rows[i];
            let y = (body.y + top - self.scroll).round();
            if !visible(y, h) {
                continue;
            }
            let r = Rect::new(body.x, y, body.w, h);
            let selected = self.selected == Some(id);
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Restore(j) | Hit::Delete(j)) if j == id);
            let glow = match (selected, focused, hovered) {
                (true, true, _) => Some((theme.accent, 0.12)),
                (true, false, _) | (_, _, true) => Some((theme.fg, 0.05)),
                _ => None,
            };
            if let Some((c, a)) = glow {
                ctx.rounded(L_TERM, Rect::new(r.x + inset, y, r.w - 2.0 * inset, h), (6.0 * s).round(), c.alpha(a));
            }
            self.hits.push((r, Hit::Row(id)));
            let line1 = y + pad_v;
            let mid = line1 + ui.h / 2.0;

            // El logo del agente o, si no se reconoció, un punto.
            let (lx, ly) = (body.x + pad, (mid - logo_px / 2.0).round());
            if !smart::draw_logo(ctx, e.agent(), lx, ly, logo_px as u32, theme.fg) {
                let d = (ch * 0.4).round();
                let (mx, my) = ((lx + logo_px / 2.0).round(), mid.round());
                ctx.rounded(L_TERM, Rect::new(mx - d / 2.0, my - d / 2.0, d, d), d / 2.0, theme.muted.alpha(0.6));
            }

            // Con el ratón encima o elegida: recuperar (a la derecha, donde está archivar en la
            // lista de agentes) y borrar. Si no, cuánto hace que se archivó.
            let mut text_end = right_edge;
            if hovered || (selected && focused) {
                let by = (mid - bs / 2.0).round();
                let mut bx = right_edge - bs;
                for (hit, icon) in [(Hit::Restore(id), Icon::ArchiveRestore), (Hit::Delete(id), Icon::Trash)] {
                    let br = Rect::new(bx, by, bs, bs);
                    let over = self.hover == Some(hit);
                    let tint = matches!(hit, Hit::Delete(_)).then_some(theme.error);
                    smart::icon_button(ctx, L_TERM, br, icon, over, tint, 0.55);
                    self.hits.push((br, hit));
                    bx -= bs + (3.0 * s).round();
                }
                text_end = bx + bs - cw;
            } else {
                let when = crate::agentstatus::duration(Duration::from_secs(now.saturating_sub(e.archived)));
                let tx = (right_edge - ctx.text_width_in(&when, font::UI | font::SMALL)).round();
                if tx - text_x0 >= 8.0 * cw {
                    ctx.text(L_TERM, tx, line1 + small_dy, &when, theme.muted, font::UI | font::SMALL);
                    text_end = tx - cw;
                }
            }
            let title = ctx.fit(e.label(), (text_end - text_x0).max(cw), font::UI);
            ctx.text(L_TERM, text_x0, line1, &title, theme.fg, font::UI);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: u64, cwd: &str, title: &str) -> Entry {
        Entry {
            id,
            cwd: Some(cwd.into()),
            project: cwd.rsplit('/').next().unwrap_or("").into(),
            title: Some(title.into()),
            ..Default::default()
        }
    }

    #[test]
    fn grouped_by_folder_newest_first() {
        let list = [e(5, "/a", "uno"), e(4, "/b", "dos"), e(3, "/a", "tres"), e(2, "/c", "cuatro")];
        let ids: Vec<u64> = grouped(&list, "").iter().map(|e| e.id).collect();
        assert_eq!(ids, [5, 3, 4, 2]);
        let ids: Vec<u64> = grouped(&list, "TRES").iter().map(|e| e.id).collect();
        assert_eq!(ids, [3]);
    }
}
