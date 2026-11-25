//! Arrastrar pestañas: reordenarlas en la barra, llevarlas a otra ventana, sacarlas a una
//! ventana nueva o soltarlas junto a un panel para que sean una columna (o fila) más de otra
//! pestaña. Si el ratón se queda un momento sobre otra pestaña, se entra en ella para poder
//! soltar la que se arrastra entre sus paneles.

use super::windows::NewWindow;
use super::*;
use crate::draw::TabBar;
use crate::renderer::{L_DRAG, L_DRAG_BADGE, L_TOP};
use winit::dpi::LogicalPosition;

/// Lo que tarda en abrirse la pestaña bajo el ratón mientras se arrastra otra.
const SPRING: Duration = Duration::from_millis(450);

/// Hueco de los botones de la ventana a la izquierda de la barra, en puntos (ver `bar_inset`).
const WINDOW_INSET: f64 = 78.0;

pub(super) struct TabDrag {
    pub(super) src: WindowId,
    tab: usize,
    press: (f32, f32),
    /// Distancia del ratón al borde izquierdo de la pestaña, en puntos.
    grab: f64,
    /// Ya se ha movido lo bastante para ser un arrastre y no un clic.
    started: bool,
    /// Cómo se ve la pestaña (título, logos, estado): se dibuja igual mientras se arrastra.
    info: crate::draw::TabInfo,
    target: Target,
    /// Última posición del ratón en pantalla, en puntos.
    last: (f64, f64),
    /// Pestaña bajo el ratón (ventana e índice) y cuándo se entra en ella.
    dwell: Option<(WindowId, usize, Instant)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    None,
    /// En la barra de una ventana, delante de la pestaña `slot` (o al final).
    Bar {
        win: WindowId,
        slot: usize,
    },
    /// Junto a un panel de la pestaña activa de una ventana, por el lado `dir`.
    Pane {
        win: WindowId,
        pane: usize,
        dir: Dir,
    },
    /// Fuera de las ventanas: una ventana nueva con la pestaña bajo el ratón.
    Window {
        x: f64,
        y: f64,
    },
}

/// Lo que dibuja cada ventana mientras se arrastra una pestaña.
#[derive(Clone, PartialEq, Default)]
pub(super) struct DragHint {
    /// La pestaña que se arrastra, si es de esta ventana (se dibuja apagada).
    pub(super) source: Option<usize>,
    /// Hueco de la barra donde caería.
    slot: Option<usize>,
    /// Parte del panel que ocuparía.
    area: Option<Rect>,
    /// El ratón está en esta ventana: ahí se dibuja la pestaña que se arrastra.
    ghost: Option<(f32, f32)>,
}

/// La mitad del panel por el lado `dir`.
fn half(r: Rect, dir: Dir) -> Rect {
    let (w, h) = ((r.w / 2.0).round(), (r.h / 2.0).round());
    match dir {
        Dir::Left => Rect::new(r.x, r.y, w, r.h),
        Dir::Right => Rect::new(r.x + r.w - w, r.y, w, r.h),
        Dir::Up => Rect::new(r.x, r.y, r.w, h),
        Dir::Down => Rect::new(r.x, r.y + r.h - h, r.w, h),
    }
}

impl App {
    /// Clic en una pestaña: puede ser el principio de un arrastre.
    pub(super) fn begin_tab_drag(&mut self, tab: usize, x: f32, y: f32) {
        let (Some(src), Some(g)) = (self.cur_id(), self.gfx.as_ref()) else { return };
        let bar = self.layout.bar.as_ref();
        let Some(pill) = bar.and_then(|b| b.tabs.iter().find(|h| h.index == tab)).map(|h| h.pill) else { return };
        let grab = ((x - pill.x) / g.scale) as f64;
        let Some(info) = self.tab_info(tab) else { return };
        self.tab_drag = Some(TabDrag {
            src,
            tab,
            press: (x, y),
            grab,
            started: false,
            info,
            target: Target::None,
            last: (0.0, 0.0),
            dwell: None,
        });
    }

    /// El ratón se mueve con una pestaña agarrada. True si el movimiento es del arrastre.
    pub(super) fn tab_drag_move(&mut self, x: f32, y: f32) -> bool {
        let Some(d) = self.tab_drag.as_ref() else { return false };
        let Some(g) = self.gfx.as_ref() else { return true };
        let scale = g.scale;
        if !d.started {
            let here = self.cur_id() == Some(d.src);
            if !here || (x - d.press.0).hypot(y - d.press.1) < 5.0 * scale {
                return true;
            }
            if let Some(d) = self.tab_drag.as_mut() {
                d.started = true;
            }
            self.peek.clear();
            self.set_cursor_icon(CursorIcon::Grabbing);
        }
        // Lo que muestra (estado, agentes) puede cambiar mientras se arrastra.
        if let Some(d) = self.tab_drag.as_ref().filter(|d| self.cur_id() == Some(d.src)) {
            if let Some(info) = self.tab_info(d.tab) {
                if let Some(d) = self.tab_drag.as_mut() {
                    d.info = info;
                }
            }
        }
        let Some((pos, _)) = self.screen_frame() else { return true };
        let s = scale as f64;
        self.drag_update((pos.x + x as f64 / s, pos.y + y as f64 / s));
        true
    }

    /// Punto de pantalla dentro de la ventana actual, en sus píxeles; None si cae fuera o
    /// la ventana no se ve.
    fn local_point(&self, (sx, sy): (f64, f64)) -> Option<(f32, f32)> {
        let g = self.gfx.as_ref()?;
        if self.occluded || g.window.is_minimized() == Some(true) {
            return None;
        }
        let (pos, size) = self.screen_frame()?;
        let (x, y) = (sx - pos.x, sy - pos.y);
        if x < 0.0 || y < 0.0 || x >= size.width || y >= size.height {
            return None;
        }
        let s = g.scale as f64;
        Some(((x * s) as f32, (y * s) as f32))
    }

    /// Dónde caería la pestaña `tab` de la ventana `src` soltada en `(x, y)` de la ventana
    /// actual, y la pestaña bajo el ratón en la que entrar si no es la activa.
    fn drop_target(&self, src: WindowId, tab: usize, (x, y): (f32, f32)) -> (Target, Option<(WindowId, usize)>) {
        let (Some(win), Some(bar)) = (self.cur_id(), self.layout.bar.as_ref()) else { return (Target::None, None) };
        if y < bar.height {
            let slot = bar.tabs.iter().filter(|h| x >= h.pill.x + h.pill.w / 2.0).count();
            let hovered = bar.tabs.iter().find(|h| h.rect.contains(x, y)).map(|h| h.index);
            let enter = hovered.filter(|&i| i != self.active).map(|i| (win, i));
            return (Target::Bar { win, slot }, enter);
        }
        // Sobre sí misma no hace nada; con el panel de cambios, la paleta o las preferencias
        // delante, tampoco.
        let own = win == src && self.active == tab;
        if own || self.diff_covers() || self.palette.is_some() || self.prefs.is_some() {
            return (Target::None, None);
        }
        let Some((pane, r)) = self.pane_at(x, y) else { return (Target::None, None) };
        // Por defecto, columna a un lado; cerca del borde de arriba o de abajo, fila.
        let (fx, fy) = ((x - r.x) / r.w, (y - r.y) / r.h);
        let dir = if fy < 0.25 {
            Dir::Up
        } else if fy > 0.75 {
            Dir::Down
        } else if fx < 0.5 {
            Dir::Left
        } else {
            Dir::Right
        };
        (Target::Pane { win, pane, dir }, None)
    }

    /// Recalcula a dónde iría la pestaña con el ratón en `screen` (puntos de pantalla) y lo
    /// que dibuja cada ventana.
    fn drag_update(&mut self, screen: (f64, f64)) {
        let Some(d) = self.tab_drag.as_ref() else { return };
        let (src, tab) = (d.src, d.tab);
        let home = self.cur_id();
        let ids = self.window_ids();
        // La ventana bajo el ratón: de las que lo tienen dentro, la activada más tarde.
        let mut under: Option<(u64, WindowId, (f32, f32))> = None;
        let mut src_tabs = 0;
        for &id in &ids {
            self.switch_to(id);
            if id == src {
                src_tabs = self.tabs.len();
            }
            if let Some(p) = self.local_point(screen) {
                if under.is_none_or(|u| self.stamp > u.0) {
                    under = Some((self.stamp, id, p));
                }
            }
        }
        let (target, enter) = match under {
            Some((_, id, p)) => {
                self.switch_to(id);
                self.drop_target(src, tab, p)
            },
            // Sacar la única pestaña de una ventana no cambia nada.
            None if src_tabs > 1 => (Target::Window { x: screen.0, y: screen.1 }, None),
            None => (Target::None, None),
        };
        if let Some(d) = self.tab_drag.as_mut() {
            d.target = target;
            d.last = screen;
            d.dwell = match (enter, d.dwell) {
                (Some((w, i)), Some(dw)) if (dw.0, dw.1) == (w, i) => Some(dw),
                (Some((w, i)), _) => Some((w, i, Instant::now() + SPRING)),
                (None, _) => None,
            };
        }
        for &id in &ids {
            self.switch_to(id);
            let mut h = DragHint::default();
            if id == src {
                h.source = Some(tab);
            }
            if let Some((_, _, p)) = under.filter(|u| u.1 == id) {
                h.ghost = Some(p);
            }
            match target {
                // En su sitio de siempre no se marca nada.
                Target::Bar { win, slot } if win == id && !(win == src && (slot == tab || slot == tab + 1)) => {
                    h.slot = Some(slot)
                },
                Target::Pane { win, pane, dir } if win == id => {
                    h.area = self.layout.rect_of(pane).map(|r| half(r, dir));
                },
                _ => {},
            }
            let h = (h != DragHint::default()).then_some(h);
            if self.drag_hint != h {
                self.drag_hint = h;
                self.redraw();
            }
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
    }

    /// Entra en la pestaña bajo el ratón cuando lleva ahí el tiempo suficiente. Devuelve
    /// cuándo hay que volver a mirar.
    pub(super) fn tab_drag_tick(&mut self) -> Option<Instant> {
        let d = self.tab_drag.as_mut()?;
        let (win, index, at) = d.dwell?;
        if Instant::now() < at {
            return Some(at);
        }
        d.dwell = None;
        let last = d.last;
        let home = self.cur_id();
        if self.switch_to(win) {
            self.select_tab(index);
        }
        self.drag_update(last);
        if let Some(h) = home {
            self.switch_to(h);
        }
        None
    }

    /// Esc o la ventana pierde el foco: la pestaña se queda donde estaba.
    pub(super) fn cancel_tab_drag(&mut self) {
        if self.tab_drag.take().is_none() {
            return;
        }
        self.clear_drag_hints();
        self.set_cursor_icon(CursorIcon::Default);
    }

    fn clear_drag_hints(&mut self) {
        let home = self.cur_id();
        for id in self.window_ids() {
            self.switch_to(id);
            if self.drag_hint.take().is_some() {
                self.redraw();
            }
        }
        if let Some(h) = home {
            self.switch_to(h);
        }
    }

    /// Se suelta la pestaña (llega a la ventana donde empezó el arrastre).
    pub(super) fn end_tab_drag(&mut self, el: &ActiveEventLoop) {
        let Some(d) = self.tab_drag.take() else { return };
        self.clear_drag_hints();
        if !self.switch_to(d.src) {
            return;
        }
        self.set_cursor_icon(CursorIcon::Default);
        if !d.started || d.tab >= self.tabs.len() {
            return;
        }
        match d.target {
            Target::None => {},
            Target::Bar { win, slot } if win == d.src => self.move_tab(d.tab, slot),
            Target::Bar { win, slot } => {
                if !self.window_ids().contains(&win) {
                    return;
                }
                let tab = self.take_tab(d.tab);
                self.switch_to(win);
                let slot = slot.min(self.tabs.len());
                self.tabs.insert(slot, tab);
                self.active = slot;
                self.structure_changed();
                self.focus_window();
            },
            Target::Pane { win, pane, dir } => {
                let found = self.switch_to(win) && self.tabs.iter().any(|t| t.root.contains(pane));
                self.switch_to(d.src);
                if !found {
                    return;
                }
                let tab = self.take_tab(d.tab);
                self.switch_to(win);
                match self.tabs.iter().position(|t| t.root.contains(pane)) {
                    Some(ti) => {
                        let horizontal = matches!(dir, Dir::Left | Dir::Right);
                        let before = matches!(dir, Dir::Left | Dir::Up);
                        let t = &mut self.tabs[ti];
                        // Los que flotaban en la pestaña que se suelta siguen flotando en esta.
                        let layout::Root { tree, floats } = tab.root;
                        t.root.insert(pane, tree, horizontal, before);
                        t.root.floats.extend(floats);
                        t.focused = tab.focused;
                        t.maximized = None;
                        self.active = ti;
                    },
                    // No debería pasar; antes que perderla, una pestaña más.
                    None => {
                        self.tabs.push(tab);
                        self.active = self.tabs.len() - 1;
                    },
                }
                self.structure_changed();
                self.focus_window();
            },
            Target::Window { x, y } => {
                let Some((_, size)) = self.screen_frame() else { return };
                let scale = self.gfx.as_ref().map_or(1.0, |g| g.scale as f64);
                let bar_h = self.layout.bar.as_ref().map_or(0.0, |b| b.height as f64) / scale;
                // La pestaña queda bajo el ratón, agarrada por el mismo punto.
                let pos = LogicalPosition::new(x - WINDOW_INSET - d.grab, y - bar_h / 2.0);
                let zoom = self.zoom;
                let tab = self.take_tab(d.tab);
                self.open_window(el, NewWindow { cwd: None, tab: Some(tab), pos: Some(pos), size: Some(size), zoom });
            },
        }
    }

    /// Mueve la pestaña `from` delante de la que ahora está en `slot` y la deja activa.
    fn move_tab(&mut self, from: usize, slot: usize) {
        let to = if slot > from { slot - 1 } else { slot }.min(self.tabs.len() - 1);
        if to != from {
            let t = self.tabs.remove(from);
            self.tabs.insert(to, t);
        }
        self.active = to;
        self.structure_changed();
    }

    /// Saca la pestaña `ti` de la ventana actual sin cerrar sus paneles.
    fn take_tab(&mut self, ti: usize) -> Tab {
        let tab = self.tabs.remove(ti);
        if ti < self.active {
            self.active -= 1;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        self.history = None;
        self.history_drawn = None;
        if self.search.as_ref().is_some_and(|s| tab.root.contains(s.pane)) {
            self.search = None;
        }
        self.peek.clear();
        if !self.tabs.is_empty() {
            self.structure_changed();
        }
        tab
    }

    /// Paleta: la pestaña activa pasa a una ventana nueva (sirve también a pantalla completa).
    pub(super) fn tab_to_new_window(&mut self) {
        if self.tabs.len() < 2 {
            return;
        }
        let (pos, size, zoom) = (self.cascade(), self.screen_frame().map(|f| f.1), self.zoom);
        let tab = self.take_tab(self.active);
        self.new_windows.push(NewWindow { cwd: None, tab: Some(tab), pos, size, zoom });
    }
}

/// Dibuja lo del arrastre en la ventana actual: dónde caería la pestaña y la pestaña misma.
pub(super) fn draw(ctx: &mut Ctx, bar: &TabBar, hint: Option<&DragHint>, drag: Option<&TabDrag>, spin: u64) {
    let Some(hint) = hint else { return };
    let theme = ctx.theme;
    let s = ctx.scale;
    let line = s.round().max(1.0);
    if let Some(a) = hint.area {
        ctx.rect(L_TOP, a, theme.accent.alpha(0.12));
        ctx.border(L_TOP, a, (2.0 * s).round(), theme.accent.alpha(0.75));
    }
    let Some(first) = bar.tabs.first() else { return };
    let (pill_y, pill_h, pill_w) = (first.pill.y, first.pill.h, first.pill.w);
    let gap = first.rect.w - first.pill.w;
    if let Some(slot) = hint.slot {
        let x = match (bar.tabs.get(slot), bar.tabs.last()) {
            (Some(h), _) => h.pill.x - gap / 2.0,
            (None, Some(h)) => h.pill.x + h.pill.w + gap / 2.0,
            (None, None) => first.pill.x,
        };
        let w = 2.0 * line;
        ctx.rounded(L_TOP, Rect::new((x - w / 2.0).round(), pill_y, w, pill_h), line, theme.accent);
    }
    let (Some((mx, my)), Some(d)) = (hint.ghost, drag) else { return };
    // La pestaña misma, dibujada como en la barra (activa y bajo el ratón, como cuando se
    // agarró), por encima de todo.
    let x = (mx - d.grab as f32 * s).round();
    let y = if my < bar.height { pill_y } else { (my - pill_h / 2.0).round() };
    let pill = Rect::new(x, y, pill_w, pill_h);
    let c = first.close;
    let close = Rect::new(x + c.x - first.pill.x, y + c.y - first.pill.y, c.w, c.h);
    let hit = crate::draw::TabHit { index: d.tab, rect: pill, pill, close, flush: false };
    let info = crate::draw::TabInfo { active: true, dragged: false, ..d.info.clone() };
    crate::draw::draw_tab(ctx, (L_DRAG, L_DRAG_BADGE), &hit, &info, true, Some((mx, my)), spin, None, Instant::now());
    // Fuera de la barra no hay terminal debajo con el que unirse: se cierra por arriba y abajo.
    if my >= bar.height {
        ctx.rect(L_DRAG, Rect::new(x, y, pill_w, line), theme.border);
        ctx.rect(L_DRAG, Rect::new(x, y + pill_h - line, pill_w, line), theme.border);
    }
}
