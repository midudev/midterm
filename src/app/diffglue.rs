//! El panel de cambios dentro de la App: abrirlo, cargarlo en segundo plano y repartirle el
//! teclado y el ratón. Vive aparte para que `app.rs` solo tenga los enganches.

use super::*;
use crate::diff::DiffSet;
use crate::diffview::{DiffView, Intent};

/// Número de cada carga, único en toda la vida de la app: una carga de un panel ya cerrado
/// no se confunde con la del que se ha vuelto a abrir.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_gen() -> u64 {
    GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl App {
    pub(super) fn diff_focused(&self) -> bool {
        self.diff.as_ref().is_some_and(|d| d.focused)
    }

    /// El panel ocupa todo el contenido: no hace falta dibujar el terminal.
    pub(super) fn diff_covers(&self) -> bool {
        self.diff.as_ref().is_some_and(|d| d.covers)
    }

    /// Área para los paneles del terminal dentro de `content` (descontando el panel acoplado).
    pub(super) fn diff_split(&self, content: Rect) -> Rect {
        match (&self.diff, &self.gfx) {
            (Some(d), Some(g)) => d.split(content, g.fonts.cell_w).1,
            _ => content,
        }
    }

    /// ⌘E: lo abre; si ya está abierto, le da el foco; si ya lo tenía, lo cierra.
    pub(super) fn toggle_diff(&mut self) {
        match self.diff.as_mut() {
            Some(d) if d.focused => self.close_diff(),
            Some(d) => {
                d.focused = true;
                self.redraw();
            },
            None => self.open_diff(),
        }
    }

    /// `midterm --diff`: la ventana se abre ya con el panel (cargando en paralelo al arranque).
    pub fn start_with_diff(&mut self) {
        let cwd = self.initial_cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(config::home_dir);
        let mut d = DiffView::new();
        let gen = next_gen();
        d.loading = true;
        d.gen = gen;
        d.cwd = Some(cwd.clone());
        self.diff = Some(d);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("diff".into()).spawn(move || {
            let set = crate::diff::load(gen, &cwd);
            let _ = proxy.send_event(UserEvent::Diff(Box::new(set)));
        });
    }

    pub(super) fn open_diff(&mut self) {
        match self.diff.as_mut() {
            Some(d) => d.focused = true,
            None => {
                self.diff = Some(DiffView::new());
                self.hovered_block = None;
                self.hovered_link = None;
                self.history = None;
                self.history_drawn = None;
                self.relayout();
            },
        }
        self.reload_diff();
        self.redraw();
    }

    pub(super) fn close_diff(&mut self) {
        if self.diff.take().is_some() {
            self.relayout();
            self.set_cursor_icon(CursorIcon::Default);
            self.redraw();
        }
    }

    /// Pide otra vez los cambios a git, en otro hilo, para el repositorio del panel activo.
    pub(super) fn reload_diff(&mut self) {
        let cwd = self.focused_pane().and_then(|p| p.cwd());
        let Some(d) = self.diff.as_mut() else { return };
        let Some(cwd) = cwd.or_else(|| d.root()) else { return };
        if d.loading {
            d.pending = true;
            return;
        }
        d.loading = true;
        d.gen = next_gen();
        d.cwd = Some(cwd.clone());
        let gen = d.gen;
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("diff".into()).spawn(move || {
            let set = crate::diff::load(gen, &cwd);
            let _ = proxy.send_event(UserEvent::Diff(Box::new(set)));
        });
        if spawned.is_err() {
            d.loading = false;
        }
    }

    /// Otro panel o pestaña del terminal: si está en otra carpeta, el panel lo sigue.
    pub(super) fn diff_follow_focus(&mut self) {
        let Some(d) = self.diff.as_ref() else { return };
        let cwd = self.focused_pane().and_then(|p| p.cwd());
        if cwd.is_some() && cwd != d.cwd {
            self.reload_diff();
        }
    }

    pub(super) fn diff_loaded(&mut self, set: DiffSet) {
        let Some(d) = self.diff.as_mut() else { return };
        if set.gen != d.gen {
            return;
        }
        d.loading = false;
        d.set_data(set);
        if std::mem::take(&mut d.pending) {
            self.reload_diff();
        }
        self.redraw();
    }

    fn diff_intent(&mut self, i: Intent) {
        match i {
            Intent::None => {},
            Intent::Redraw => self.redraw(),
            Intent::Close => self.close_diff(),
            Intent::Relayout => {
                self.relayout();
                self.redraw();
            },
            Intent::Copy(path) => {
                self.clipboard.set(&path);
                self.toast(crate::i18n::tf(crate::i18n::S::PathCopied, &[&path]));
            },
            Intent::Reload => self.reload_diff(),
            Intent::Unfocus => {
                if let Some(d) = self.diff.as_mut() {
                    d.focused = false;
                }
                self.redraw();
            },
        }
    }

    /// Teclas sin ⌘ con el panel enfocado. true si se las queda.
    pub(super) fn diff_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.diff_focused() || self.cmd_held() {
            return false;
        }
        // ⌃⇥ sigue cambiando de pestaña.
        if self.mods.control_key() && ev.logical_key == Key::Named(NamedKey::Tab) {
            return false;
        }
        let mods = self.mods;
        let Some(d) = self.diff.as_mut() else { return false };
        let i = d.key(ev, mods);
        self.diff_intent(i);
        true
    }

    /// Atajos con ⌘ que tienen que ver con el panel. true si se ha encargado de él.
    pub(super) fn diff_cmd(&mut self, ev: &KeyEvent) -> bool {
        let (shift, alt, ctrl) = (self.mods.shift_key(), self.mods.alt_key(), self.mods.control_key());
        let key = match ev.key_without_modifiers().as_ref() {
            Key::Character(s) => s.to_lowercase(),
            Key::Named(NamedKey::ArrowLeft) => "←".into(),
            Key::Named(NamedKey::ArrowRight) => "→".into(),
            Key::Named(NamedKey::ArrowUp) => "↑".into(),
            Key::Named(NamedKey::ArrowDown) => "↓".into(),
            _ => return false,
        };
        if key == "e" && !alt && !ctrl && !shift {
            self.toggle_diff();
            return true;
        }
        let Some(d) = self.diff.as_ref() else { return false };
        if !d.focused {
            // ⌘⌥→ desde el panel del terminal más a la derecha: al panel de cambios.
            let edge =
                self.focused_id().is_some_and(|id| layout::neighbor(&self.layout.panes, id, Dir::Right).is_none());
            if key == "→" && alt && !ctrl && !d.covers && edge {
                self.diff_intent(Intent::Redraw);
                if let Some(d) = self.diff.as_mut() {
                    d.focused = true;
                }
                return true;
            }
            return false;
        }
        match key.as_str() {
            "w" if !shift => self.close_diff(),
            "←" if alt && !ctrl => {
                if !d.covers {
                    self.diff_intent(Intent::Unfocus);
                }
            },
            "↑" | "↓" if !alt && !ctrl && !shift => {
                let i = self.diff.as_mut().map(|d| d.edge(key == "↓")).unwrap_or(Intent::None);
                self.diff_intent(i);
            },
            "c" if !shift => {
                if let Some(p) = d.current_path() {
                    self.diff_intent(Intent::Copy(p));
                }
            },
            "r" => self.reload_diff(),
            // Acciones del terminal que no pintan nada con el panel enfocado.
            "v" | "k" | "a" | "f" | "g" | "↑" | "↓" | "→" | "←" => {},
            _ => return false,
        }
        true
    }

    /// Botón del ratón. true si era para el panel.
    pub(super) fn diff_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(d) = self.diff.as_mut() else { return false };
        if state == ElementState::Released {
            if button == MouseButton::Left && d.release() {
                self.on_mouse_move(x, y);
                self.redraw();
                return true;
            }
            return false;
        }
        if button != MouseButton::Left {
            return d.contains(x, y);
        }
        match d.press(x, y) {
            Some(i) => {
                self.diff_intent(i);
                true
            },
            None => {
                // Clic en el terminal: el foco vuelve a él.
                if d.focused {
                    d.focused = false;
                    self.redraw();
                }
                false
            },
        }
    }

    /// Movimiento del ratón. true si era para el panel.
    pub(super) fn diff_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let busy = self.mouse.selecting.is_some() && self.mouse.left_down
            || self.mouse.reporting.is_some()
            || self.mouse.divider.is_some()
            || self.prefs.is_some()
            || self.palette.is_some();
        if busy {
            return false;
        }
        let Some(d) = self.diff.as_mut() else { return false };
        let Some((intent, icon)) = d.mouse_move(x, y) else { return false };
        let inside = d.contains(x, y) || d.dragging();
        self.diff_intent(intent);
        if inside {
            self.set_cursor_icon(icon);
            let cleared = self.hovered_block.take().is_some()
                | self.hovered_link.take().is_some()
                | self.hovered_divider.take().is_some();
            if cleared {
                self.redraw();
            }
        }
        inside
    }

    /// Rueda o trackpad. true si era para el panel.
    pub(super) fn diff_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        let shift = self.mods.shift_key();
        let (cw, ch) = self.gfx.as_ref().map(|g| (g.fonts.cell_w, g.fonts.cell_h)).unwrap_or((8.0, 16.0));
        let Some(d) = self.diff.as_mut() else { return false };
        if !d.rect.contains(x, y) {
            return false;
        }
        let (mut dx, mut dy) = match delta {
            MouseScrollDelta::LineDelta(dx, dy) => (dx * 3.0 * cw, dy * 3.0 * ch),
            MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32),
        };
        if shift && dx == 0.0 {
            std::mem::swap(&mut dx, &mut dy);
        }
        // Un solo eje a la vez: en un gesto casi vertical, el trackpad no mueve el texto de lado.
        if dx.abs() > dy.abs() {
            dy = 0.0;
        } else {
            dx = 0.0;
        }
        let i = d.wheel(dx, dy, x, y);
        self.diff_intent(i);
        true
    }

    /// ¿Cae ese punto (en píxeles) sobre un chip de git del prompt (rama o cambios)? Va por
    /// píxeles y no por celda porque el chip no coincide con su fila: baja hasta la vacía de
    /// debajo y se corre a la izquierda (ver `draw`).
    pub(super) fn git_chip_at(&self, pid: usize, rect: Rect, x: f32, y: f32) -> bool {
        use crate::draw::{CHIP_DROP, CHIP_INSET, CHIP_TOP};
        let Some(g) = self.gfx.as_ref() else { return false };
        let Some(p) = self.panes.get(&pid) else { return false };
        let pad = (self.cfg.padding * g.scale).round();
        let (cw, ch) = (g.fonts.cell_w, g.fonts.cell_h);
        let s = p.shared.lock();
        let t = &s.term;
        let (ox, oy) = crate::draw::grid_origin(t, rect, pad, ch);
        let fx = (x - ox + (cw * CHIP_INSET).round()) / cw;
        let fy = (y - oy) / ch;
        if fx < 0.0 || fy < 0.0 {
            return false;
        }
        let col = Column(fx as usize);
        if col.0 >= t.columns() {
            return false;
        }
        let row = fy.floor() as i32 - t.grid().display_offset() as i32;
        // Un chip partido no se dibuja, así que tampoco se puede pulsar.
        let is_git = |line: i32| {
            let Some(link) = crate::draw::whole_chip_at(t, Line(line), col.0) else { return false };
            matches!(crate::scanner::parse_mark(link.uri()), Some((_, Some("git" | "diff"))))
        };
        let frac = fy.fract();
        (frac <= CHIP_DROP && is_git(row - 1)) || (frac >= CHIP_TOP && is_git(row))
    }
}
