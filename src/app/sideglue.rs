//! La barra lateral de agentes dentro de la App (la vista está en `crate::sidebar`): su sitio en
//! la ventana, el botón de plegarla, y repartirle el teclado y el ratón.

use super::*;
use crate::sidebar::{self, Intent as SideIntent};
use crate::smart;

impl App {
    /// Ancho de la barra lateral en la ventana actual (0 si está plegada). En una ventana muy
    /// estrecha no se pone, aunque esté abierta: no dejaría sitio al terminal.
    pub(super) fn sidebar_width(&self) -> f32 {
        let Some(g) = self.gfx.as_ref().filter(|_| self.sidebar.open) else { return 0.0 };
        let w = sidebar::width(&g.fonts, g.scale);
        if (g.window.inner_size().width as f32) < w * 2.4 {
            return 0.0;
        }
        w
    }

    /// Dónde empieza la barra de pestañas y dónde la primera pestaña: tras la barra lateral o,
    /// plegada, tras los botones de la ventana y el de desplegarla.
    pub(super) fn bar_origin(&self) -> (f32, f32) {
        let inset = self.bar_inset();
        let side = self.sidebar_width();
        if side > 0.0 {
            return (side, side);
        }
        let Some(g) = &self.gfx else { return (0.0, inset) };
        let t = sidebar::toggle_rect(&g.fonts, g.scale, inset);
        (0.0, t.x + t.w + (4.0 * g.scale).round())
    }

    /// El botón de desplegar, con la barra plegada (abierta, lo pone ella).
    pub(super) fn sidebar_toggle_rect(&self) -> Option<Rect> {
        let g = self.gfx.as_ref().filter(|_| self.sidebar_width() == 0.0)?;
        Some(sidebar::toggle_rect(&g.fonts, g.scale, self.bar_inset()))
    }

    pub(super) fn toggle_sidebar(&mut self) {
        // Abierta pero sin sitio (ventana estrecha): el botón la enseña como plegada; pulsarlo no
        // puede abrirla, así que la deja plegada de verdad.
        let shown = self.sidebar_width() > 0.0;
        self.sidebar.open = !shown;
        if !self.sidebar.open {
            self.sidebar.blur();
            self.sidebar.leave();
        }
        self.sidebar.toggle_hover = false;
        self.relayout();
        self.redraw();
    }

    /// Filas de la lista que entran o salen al buscar o filtrar: un frame por paso mientras
    /// dura, y cuándo toca el siguiente.
    pub(super) fn sidebar_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.occluded || self.sidebar_width() == 0.0 || !self.sidebar.animating(now) {
            return None;
        }
        self.redraw();
        Some(now + Duration::from_millis(16))
    }

    /// ⇧⌘A: la abre (con el foco); abierta, le da el foco; con el foco, la pliega.
    pub(super) fn sidebar_shortcut(&mut self) {
        if self.sidebar_width() == 0.0 {
            self.toggle_sidebar();
            self.sidebar.focused = self.sidebar_width() > 0.0;
        } else if self.sidebar.focused {
            self.toggle_sidebar();
        } else {
            self.sidebar.focused = true;
        }
        self.redraw();
    }

    fn sidebar_intent(&mut self, i: SideIntent) {
        match i {
            SideIntent::None => {},
            SideIntent::Redraw => self.redraw(),
            SideIntent::Toggle => self.toggle_sidebar(),
            SideIntent::NewSession => {
                self.sidebar.blur();
                self.new_home_tab(None);
            },
            SideIntent::NewProject => {
                self.sidebar.blur();
                self.pick_project();
                self.redraw();
            },
            SideIntent::DragWindow => self.titlebar_press(),
            SideIntent::Unfocus => {
                self.sidebar.blur();
                self.redraw();
            },
            SideIntent::ShowArchive => {
                self.archive.reload();
                self.redraw();
            },
            SideIntent::Restore(id) => self.restore_archived(id),
            SideIntent::Forget(id) => self.forget_archived(id),
            SideIntent::EmptyArchive => self.empty_archive(),
            SideIntent::Smart(si) => match si {
                smart::Intent::Go(pane) => {
                    self.sidebar.blur();
                    self.go_to_pane(pane);
                },
                // Esc, como al pulsarlo en el panel del agente.
                smart::Intent::Interrupt(pane) => {
                    if let Some(p) = self.panes.get(&pane) {
                        p.write(vec![0x1b]);
                    }
                    self.redraw();
                },
                smart::Intent::Archive(pane) => self.archive_agent(pane),
                smart::Intent::Unfocus => {
                    self.sidebar.blur();
                    self.redraw();
                },
                _ => self.redraw(),
            },
        }
    }

    // ───────────────────────── Teclado y ratón ─────────────────────────

    /// Teclas sin ⌘ con la barra enfocada. true si se las queda.
    pub(super) fn sidebar_key(&mut self, ev: &KeyEvent) -> bool {
        if !self.sidebar.focused || self.cmd_held() {
            return false;
        }
        if self.sidebar_width() == 0.0 {
            self.sidebar.blur();
            return false;
        }
        // ⌃⇥ sigue cambiando de pestaña.
        if self.mods.control_key() && ev.logical_key == Key::Named(NamedKey::Tab) {
            return false;
        }
        let mods = self.mods;
        let i = self.sidebar.key(ev, mods);
        self.sidebar_intent(i);
        true
    }

    /// Atajos con ⌘ de la barra enfocada (⌘F, ⌘⌫). true si se ha encargado.
    pub(super) fn sidebar_cmd(&mut self, ev: &KeyEvent) -> bool {
        if !self.sidebar.focused || self.mods.alt_key() || self.mods.control_key() || self.mods.shift_key() {
            return false;
        }
        let Some(i) = self.sidebar.cmd_key(ev) else { return false };
        self.sidebar_intent(i);
        true
    }

    /// Texto (método de entrada, pegado) con la barra enfocada: va al buscador. true si era suyo
    /// (con la barra enfocada no llega nunca al terminal).
    pub(super) fn sidebar_text(&mut self, text: &str) -> bool {
        if !self.sidebar.focused {
            return false;
        }
        if self.sidebar.type_text(text) {
            self.redraw();
        }
        true
    }

    /// Botón del ratón: en la barra, en su botón de desplegar o, fuera de ella, le quita el
    /// foco. true si era para ella.
    pub(super) fn sidebar_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let pressed = state == ElementState::Pressed;
        if self.sidebar_toggle_rect().is_some_and(|r| r.contains(x, y)) {
            if pressed && button == MouseButton::Left {
                self.toggle_sidebar();
            }
            return true;
        }
        let side = self.sidebar_width();
        if x >= side || !pressed {
            if pressed && self.sidebar.focused {
                self.sidebar.blur();
                self.redraw();
            }
            return false;
        }
        if pressed && button == MouseButton::Left {
            let i = self.sidebar.press(x, y);
            self.sidebar_intent(i);
            self.redraw();
        }
        true
    }

    /// Ratón encima de la barra o de su botón de desplegar. true si era para ellos.
    pub(super) fn sidebar_mouse_move(&mut self, x: f32, y: f32) -> bool {
        // Una selección o un divisor que se arrastran siguen siendo suyos aunque pasen por encima.
        if self.mouse.left_down && (self.mouse.selecting.is_some() || self.mouse.divider.is_some()) {
            return false;
        }
        let over_toggle = self.sidebar_toggle_rect().is_some_and(|r| r.contains(x, y));
        if over_toggle != self.sidebar.toggle_hover {
            self.sidebar.toggle_hover = over_toggle;
            self.redraw();
        }
        if over_toggle {
            self.set_cursor_icon(CursorIcon::Pointer);
            return true;
        }
        if x >= self.sidebar_width() {
            if self.sidebar.leave() {
                self.redraw();
            }
            return false;
        }
        let (changed, icon) = self.sidebar.mouse_move(x, y);
        self.set_cursor_icon(icon);
        if changed {
            self.redraw();
        }
        if self.hovered_divider.take().is_some() {
            self.redraw();
        }
        true
    }

    /// Rueda sobre la barra. true si era para ella.
    pub(super) fn sidebar_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, _) = self.mouse.pos;
        if x >= self.sidebar_width() {
            return false;
        }
        let ch = self.gfx.as_ref().map_or(16.0, |g| g.fonts.cell_h);
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy * 3.0 * ch,
            MouseScrollDelta::PixelDelta(p) => p.y as f32,
        };
        if self.sidebar.wheel(dy) {
            self.redraw();
        }
        true
    }
}
