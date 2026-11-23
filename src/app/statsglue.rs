//! La página del uso de los agentes dentro de la App (la vista y los datos están en
//! `crate::stats`): abrirla y cerrarla, leer los registros en otro hilo y repartirle el teclado,
//! el ratón y la rueda.
//!
//! Es de cada ventana y tapa su contenido (la barra lateral y las pestañas siguen ahí). Si se
//! cambia de pestaña o el foco se va a otro panel (un agente de la barra lateral, ⌘T…), se quita.
//! Lo leído lo comparten las ventanas.

use super::*;
use std::sync::Arc;

use crate::stats::{Intent as StatsIntent, Progress, StatsView};

/// Cada cuánto se repinta mientras se leen los registros (la cuenta de ficheros).
const LOADING_FRAME: Duration = Duration::from_millis(120);

impl App {
    /// ⇧⌘U: abre la página o, abierta, la cierra.
    pub(super) fn toggle_stats(&mut self) {
        if self.stats.take().is_some() {
            self.stats_closed();
            return;
        }
        self.palette = None;
        self.sidebar.blur();
        self.peek.clear();
        self.hovered_block = None;
        self.hovered_link = None;
        self.mouse.folded = None;
        let mut view = StatsView::new();
        view.anchor = (self.active, self.focused_id());
        if let Some((gen, data)) = &self.stats_data {
            view.sync(*gen, data);
        }
        self.stats = Some(view);
        // Siempre se vuelve a leer: lo que no ha cambiado sale de la caché en un momento.
        self.stats_reload();
        self.set_cursor_icon(CursorIcon::Default);
        self.redraw();
    }

    fn stats_closed(&mut self) {
        // Lo leído ocupa memoria: se suelta (otra ventana con la página abierta tiene su copia).
        self.stats_data = None;
        self.set_cursor_icon(CursorIcon::Default);
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        self.redraw();
    }

    fn stats_reload(&mut self) {
        if self.stats_progress.is_some() {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.stats_progress = Some(progress.clone());
        crate::stats::spawn_load(self.proxy.clone(), progress);
    }

    pub(super) fn stats_loaded(&mut self, data: crate::stats::Data) {
        self.stats_progress = None;
        self.sidebar_usage = crate::stats::WeekUsage::from_tasks(&data.tasks, data.at);
        self.sidebar_usage_due = Some(Instant::now() + Duration::from_secs(300));
        self.refresh_home_projects();
        let gen = self.stats_data.as_ref().map_or(1, |d| d.0 + 1);
        let data = Arc::new(data);
        let mut any_open = false;
        if let Some(view) = self.stats.as_mut() {
            view.sync(gen, &data);
            any_open = true;
        }
        any_open |= self.others.iter().any(|w| w.has_stats());
        // Si el usuario cerró Estadísticas antes de terminar la carga, no retener `Data` en RAM.
        if any_open {
            self.stats_data = Some((gen, data));
        }
        self.redraw_all();
    }

    /// Dónde va la página: todo el contenido, bajo las pestañas y a la derecha de la barra lateral.
    fn stats_rect(&self) -> Option<Rect> {
        let g = self.gfx.as_ref()?;
        let size = g.window.inner_size();
        let (w, h) = (size.width as f32, size.height as f32);
        let (x0, _) = self.bar_origin();
        let top = self.layout.bar.as_ref().map_or(0.0, |b| b.height);
        Some(Rect::new(x0, top, (w - x0).max(1.0), (h - top).max(1.0)))
    }

    /// Antes de pintar: la quita si se ha cambiado de pestaña o de panel, le pasa la última
    /// lectura y devuelve dónde va.
    pub(super) fn stats_follow(&mut self) -> Option<Rect> {
        let anchor = (self.active, self.focused_id());
        if self.stats.as_ref().is_some_and(|s| s.anchor != anchor) {
            self.stats = None;
            self.stats_data = None;
            self.set_cursor_icon(CursorIcon::Default);
        }
        let view = self.stats.as_mut()?;
        if let Some((gen, data)) = &self.stats_data {
            view.sync(*gen, data);
        }
        self.stats_rect()
    }

    fn stats_intent(&mut self, intent: StatsIntent) {
        match intent {
            StatsIntent::None => {},
            StatsIntent::Redraw => self.redraw(),
            StatsIntent::Close => {
                self.stats = None;
                self.stats_closed();
            },
            StatsIntent::Reload => {
                self.stats_reload();
                self.redraw();
            },
            StatsIntent::OpenProject(dir) => {
                self.stats = None;
                self.stats_data = None;
                self.set_cursor_icon(CursorIcon::Default);
                self.new_tab(Some(dir));
                self.redraw();
            },
        }
    }

    /// Las teclas sin ⌘ son de la página; con ⌘, solo ⌘W (la cierra): el resto de atajos siguen.
    pub(super) fn stats_key(&mut self, ev: &KeyEvent) -> bool {
        if self.stats.is_none() || self.sidebar.focused {
            return false;
        }
        let mods = self.mods;
        if mods.super_key() {
            if !mods.shift_key() && ev.key_without_modifiers().as_ref() == Key::Character("w") {
                self.toggle_stats();
                return true;
            }
            return false;
        }
        if let Some(intent) = self.stats.as_mut().map(|s| s.key(ev, mods)) {
            self.stats_intent(intent);
        }
        true
    }

    fn stats_at(&self, x: f32, y: f32) -> bool {
        self.stats.is_some()
            && self.palette.is_none()
            && self.prefs.is_none()
            && self.stats_rect().is_some_and(|r| r.contains(x, y))
    }

    pub(super) fn stats_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if !self.stats_at(x, y) {
            return false;
        }
        if state == ElementState::Pressed && button == MouseButton::Left {
            if let Some(intent) = self.stats.as_mut().map(|s| s.press(x, y)) {
                self.stats_intent(intent);
            }
        }
        true
    }

    pub(super) fn stats_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if !self.stats_at(x, y) {
            if self.stats.as_mut().is_some_and(|s| s.leave()) {
                self.redraw();
            }
            return false;
        }
        let Some((redraw, icon)) = self.stats.as_mut().map(|s| s.mouse_move(x, y)) else { return false };
        self.set_cursor_icon(icon);
        if redraw {
            self.redraw();
        }
        true
    }

    pub(super) fn stats_scroll(&mut self, delta: MouseScrollDelta) -> bool {
        let (x, y) = self.mouse.pos;
        if !self.stats_at(x, y) {
            return false;
        }
        if self.stats.as_mut().is_some_and(|s| s.wheel(delta)) {
            self.redraw();
        }
        true
    }

    /// Mientras se lee, un frame de vez en cuando para la cuenta de ficheros.
    pub(super) fn stats_wake(&mut self) -> Option<Instant> {
        if self.stats_progress.is_none() || self.occluded {
            return None;
        }
        let now = Instant::now();
        let view = self.stats.as_mut()?;
        match view.tick {
            Some(t) if now < t => Some(t),
            _ => {
                let next = now + LOADING_FRAME;
                view.tick = Some(next);
                self.redraw();
                Some(next)
            },
        }
    }
}
