//! Movimiento de la barra de espacios. Cada pestaña se sigue por su identidad (`TabInfo::key`),
//! no por su sitio, y se dibuja con su ancho y su presencia animados:
//!
//! - Una nueva (⌘T) nace sin ancho donde le toca y crece mientras aparece; las de su derecha y el
//!   `+` se apartan solos, porque cada una va donde acaba la anterior.
//! - Una que se cierra encoge hasta desaparecer en su sitio, y las demás llenan el hueco.
//! - Si cambia el ancho (otro título, otro agente), va al nuevo sin saltar.
//! - El resaltado de la activa se desliza de la que lo tenía a la nueva, y el texto y los iconos
//!   pasan de apagados a encendidos con él.
//! - Bajo el ratón, el fondo y el botón de cerrar se encienden con un fundido.
//! - Al arrastrar, las vecinas abren hueco sin cambiar el orden real hasta soltar.
//!
//! Lo que se pulsa se calcula con la distribución final (`TabBar`): durante una transición no
//! cambia lo que hay bajo el ratón al soltarlo.

use std::time::{Duration, Instant};

use crate::anim::{self, Tween};
use crate::draw::{TabBar, TabInfo};
use crate::layout::Rect;

/// Lo que tarda en irse una pestaña cerrada (encoger y apagarse).
const LEAVE: Duration = Duration::from_millis(220);
/// Lo que tardan el texto y los iconos en encenderse o apagarse al cambiar de pestaña activa.
const ACTIVATE: Duration = Duration::from_millis(200);

/// Una pestaña tal como se dibuja en este frame.
pub struct ShownTab {
    /// Su índice en la lista de ahora (`None`: es una que se está yendo).
    pub index: Option<usize>,
    pub info: TabInfo,
    /// La píldora, con el ancho de este frame.
    pub pill: Rect,
    /// Cuánto está (0: aún no ha llegado o ya se ha ido).
    pub alpha: f32,
    /// Cuánto está bajo el ratón y cuánto es la activa (0 a 1).
    pub hover: f32,
    pub active: f32,
}

pub struct Shown {
    pub tabs: Vec<ShownTab>,
    /// El resaltado de la activa, donde va en este frame.
    pub highlight: Option<Rect>,
    /// El `+` de espacio nuevo, tras la última.
    pub new_space: Rect,
    /// La activa pasa por encima de sus vecinas hasta que aterriza en su sitio.
    pub lifted: bool,
    pub placeholder: Option<Rect>,
}

struct Drag {
    key: u64,
    start: f32,
    grab: f32,
    left: Option<f32>,
}

struct Preview {
    from: usize,
    to: usize,
    left: f32,
    hole: Rect,
}

impl Drag {
    /// Usa la geometría sin animar para que apartar una vecina no cambie el destino.
    /// El borde que avanza tiene que cruzar el centro de la vecina, sea cual sea su ancho.
    fn preview(&self, bar: &TabBar, from: usize, key: u64) -> Option<Preview> {
        if self.key != key || bar.tabs.len() < 2 {
            return None;
        }
        let mut hole = bar.tabs.get(from)?.pill;
        let last = bar.tabs.last()?.pill;
        let left = self.left?.clamp(bar.tabs[0].pill.x, last.x + last.w - hole.w);
        let to = if left < hole.x {
            let i = bar.tabs[..from].partition_point(|h| h.pill.center().0 <= left);
            hole.x = bar.tabs[i].pill.x;
            i
        } else {
            let i = from + bar.tabs[from + 1..].partition_point(|h| h.pill.center().0 < left + hole.w);
            let next = bar.tabs[i].pill;
            hole.x = next.x + next.w - hole.w;
            i
        };
        Some(Preview { from, to, left, hole })
    }
}

struct Slot {
    key: u64,
    info: TabInfo,
    x: Tween,
    width: Tween,
    presence: Tween,
    hover: Tween,
    active: Tween,
    leaving: bool,
}

/// El resaltado yendo hacia la pestaña `key` desde `from`.
struct Glide {
    key: u64,
    from: Rect,
    start: Instant,
}

#[derive(Default)]
pub struct TabMotion {
    slots: Vec<Slot>,
    drag: Option<Drag>,
    lifted: Option<u64>,
    glide: Option<Glide>,
    /// Dónde se dibujó el resaltado en el último frame: de ahí sale si cambia la activa.
    last_highlight: Option<Rect>,
    /// Dónde empieza y acaba la tira: si cambia (otro tamaño de ventana, la barra lateral), todo
    /// va a su sitio sin animar, que lo que se mueve es la ventana.
    frame: Option<Rect>,
}

fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rect::new(m(a.x, b.x), m(a.y, b.y), m(a.w, b.w), m(a.h, b.h))
}

impl TabMotion {
    pub fn press(&mut self, key: u64, x: f32, pill: Rect) {
        self.drag = Some(Drag { key, start: x, grab: x - pill.x, left: None });
    }

    pub fn drag_to(&mut self, x: f32, scale: f32) -> bool {
        let Some(d) = &mut self.drag else { return false };
        if d.left.is_none() && (x - d.start).abs() < 4.0 * scale {
            return false;
        }
        d.left = Some(x - d.grab);
        true
    }

    pub fn pressed(&self) -> bool {
        self.drag.is_some()
    }

    pub fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.left.is_some())
    }

    pub fn cancel(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub fn release(&mut self, bar: &TabBar, from: usize, key: u64) -> Option<usize> {
        self.drag.take()?.preview(bar, from, key).map(|p| p.to)
    }

    /// Pone al día las pestañas con las de `tabs` (y su distribución final, `bar`) y dice dónde
    /// se dibuja cada una en este frame. `hovered`: el índice de la que está bajo el ratón.
    /// `still`: sin animaciones (reducir movimiento, o la ventana no se ve).
    pub fn update(
        &mut self,
        bar: &TabBar,
        tabs: &[TabInfo],
        hovered: Option<usize>,
        still: bool,
        now: Instant,
    ) -> Shown {
        let frame = bar.strip;
        let (inset, margin, pill_h) = (frame.x, frame.y, frame.h);
        let snap = still || self.frame != Some(frame);
        let active = tabs.iter().position(|t| t.active);
        let preview = active.and_then(|i| self.drag.as_ref()?.preview(bar, i, tabs[i].key));
        let active = active.map(|i| tabs[i].key);
        if preview.is_some() {
            self.lifted = active;
        } else if snap || self.lifted != active {
            self.lifted = None;
        }
        self.frame = Some(frame);
        let gap = bar.gap;

        // Las de ahora en su orden; las que se van, tras la que tenían delante.
        let target = |i: usize| bar.tabs.iter().find(|h| h.index == i).map_or(0.0, |h| h.pill.w);
        let mut old = std::mem::take(&mut self.slots);
        let mut order: Vec<(f32, Slot)> = Vec::with_capacity(tabs.len() + old.len());
        let mut anchor = -1.0;
        for (k, mut s) in old.drain(..).enumerate() {
            match tabs.iter().position(|t| t.key == s.key) {
                Some(i) => {
                    anchor = i as f32;
                    let t = &tabs[i];
                    s.info = t.clone();
                    s.leaving = false;
                    self.aim(&mut s, target(i), hovered == Some(i), now);
                    order.push((i as f32, s));
                },
                None => {
                    if !s.leaving {
                        s.leaving = true;
                        s.width.set(0.0, now, LEAVE);
                        s.presence.set(0.0, now, LEAVE);
                        s.hover.set(0.0, now, anim::HOVER_OUT);
                        s.active.set(0.0, now, LEAVE);
                    }
                    order.push((anchor + 0.5 + k as f32 * 1e-3, s));
                },
            }
        }
        for (i, t) in tabs.iter().enumerate() {
            if order.iter().any(|(_, s)| s.key == t.key) {
                continue;
            }
            // Nueva: sin ancho y sin estar, y de ahí a su sitio.
            let mut s = Slot {
                key: t.key,
                info: t.clone(),
                x: Tween::at(inset, now),
                width: Tween::at(0.0, now),
                presence: Tween::at(0.0, now),
                hover: Tween::at(0.0, now),
                active: Tween::at(0.0, now),
                leaving: false,
            };
            self.aim(&mut s, target(i), hovered == Some(i), now);
            order.push((i as f32, s));
        }
        crate::sort::by(&mut order, |a, b| a.0.total_cmp(&b.0));
        self.slots = order.into_iter().map(|(_, s)| s).collect();
        self.slots.retain(|s| !s.leaving || s.width.moving(now) || s.presence.moving(now));
        if snap || preview.is_some() {
            for s in &mut self.slots {
                for t in [&mut s.width, &mut s.presence, &mut s.hover, &mut s.active] {
                    t.snap(t.target(), now);
                }
            }
            self.slots.retain(|s| !s.leaving);
            self.glide = None;
        }

        // Cada una, donde acaba la anterior.
        let mut x = inset;
        let mut shown = Vec::with_capacity(self.slots.len());
        for s in &mut self.slots {
            let w = s.width.value(now).max(0.0);
            let alpha = s.presence.value(now).clamp(0.0, 1.0);
            let index = tabs.iter().position(|t| t.key == s.key);
            let mut dest = x;
            if let (Some(p), Some(i)) = (&preview, index) {
                if i == p.from {
                    dest = p.left;
                } else if p.from < i && i <= p.to {
                    dest -= p.hole.w + gap;
                } else if p.to <= i && i < p.from {
                    dest += p.hole.w + gap;
                }
            }
            if snap || self.lifted.is_none() || (preview.is_some() && s.info.active) {
                s.x.snap(dest, now);
            } else {
                s.x.set(dest, now, anim::OPEN);
            }
            let pill = Rect::new(s.x.value(now), margin, w, pill_h);
            x += w + gap * alpha;
            if w < 0.5 || alpha <= 0.0 {
                continue;
            }
            let hover = s.hover.value(now).clamp(0.0, 1.0);
            let active = s.active.value(now).clamp(0.0, 1.0);
            shown.push(ShownTab { index, info: s.info.clone(), pill, alpha, hover, active });
        }
        let new_space = if bar.new_space.w > 0.0 {
            Rect::new(x, bar.new_space.y, bar.new_space.w, bar.new_space.h)
        } else {
            bar.new_space
        };

        // El resaltado va con la activa; si la activa cambia, se desliza desde donde estaba.
        if self.lifted.is_some() && preview.is_none() && !self.slots.iter().any(|s| s.x.moving(now)) {
            self.lifted = None;
            self.last_highlight = None;
        }
        let at = active.and_then(|k| shown.iter().find(|t| t.info.key == k)).map(|t| t.pill);
        if self.lifted.is_some() {
            self.glide = None;
        } else if self.glide.as_ref().map(|g| g.key) != active {
            self.glide = match (active, self.last_highlight, snap) {
                (Some(key), Some(from), false) => Some(Glide { key, from, start: now }),
                _ => None,
            };
        }
        let highlight = at.map(|to| match &self.glide {
            Some(g) => {
                let k =
                    now.saturating_duration_since(g.start).as_secs_f32() / (anim::MOVE.as_secs_f32() * anim::slow());
                if k >= 1.0 {
                    to
                } else {
                    lerp(g.from, to, anim::ease_out(k))
                }
            },
            None => to,
        });
        if highlight.is_some() || active.is_none() {
            self.last_highlight = highlight;
        }
        Shown { tabs: shown, highlight, new_space, lifted: self.lifted.is_some(), placeholder: preview.map(|p| p.hole) }
    }

    fn aim(&self, s: &mut Slot, width: f32, hovered: bool, now: Instant) {
        s.width.set(width, now, anim::MOVE);
        s.presence.set(if width > 0.0 { 1.0 } else { 0.0 }, now, anim::MOVE);
        let (h, dur) = if hovered { (1.0, anim::HOVER_IN) } else { (0.0, anim::HOVER_OUT) };
        s.hover.set(h, now, dur);
        s.active.set(if s.info.active { 1.0 } else { 0.0 }, now, ACTIVATE);
    }

    /// Algo se sigue moviendo: hace falta otro frame.
    pub fn moving(&self, now: Instant) -> bool {
        let glide = self
            .glide
            .as_ref()
            .is_some_and(|g| now.saturating_duration_since(g.start) < anim::MOVE.mul_f32(anim::slow()));
        glide
            || self.slots.iter().any(|s| {
                s.x.moving(now)
                    || s.width.moving(now)
                    || s.presence.moving(now)
                    || s.hover.moving(now)
                    || s.active.moving(now)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{TabHit, TabInfo};
    use crate::pane::Activity;

    fn info(key: u64, active: bool) -> TabInfo {
        TabInfo {
            key,
            label: format!("t{key}"),
            active,
            activity: None,
            status: Activity::default(),
            icons: Vec::new(),
        }
    }

    /// Una barra con pestañas de 100 de ancho y 4 entre ellas, desde x = 10.
    fn bar(n: usize) -> TabBar {
        let tabs = (0..n)
            .map(|i| {
                let pill = Rect::new(10.0 + i as f32 * 104.0, 4.0, 100.0, 30.0);
                TabHit { index: i, rect: Rect::new(pill.x, 0.0, 100.0, 38.0), pill, close: Rect::default() }
            })
            .collect();
        let end = 10.0 + n as f32 * 104.0;
        TabBar {
            height: 38.0,
            tabs,
            gap: 4.0,
            new_space: Rect::new(end, 4.0, 30.0, 30.0),
            strip: Rect::new(10.0, 4.0, 890.0, 30.0),
            agents: Rect::default(),
            ports: Rect::default(),
            procs: Rect::default(),
            stats: Rect::default(),
            remote: Rect::default(),
            revoke: Rect::default(),
            update: Rect::default(),
        }
    }

    #[test]
    fn clicks_and_cancel_never_reorder() {
        let b = bar(3);
        let mut m = TabMotion::default();
        m.press(2, 160.0, b.tabs[1].pill);
        assert!(!m.drag_to(167.0, 2.0));
        assert_eq!(m.release(&b, 1, 2), None);
        m.press(2, 160.0, b.tabs[1].pill);
        assert!(m.drag_to(168.0, 2.0));
        assert!(m.drag_to(-80.0, 2.0));
        assert!(m.cancel());
        assert!(!m.dragging());
        assert_eq!(m.release(&b, 1, 2), None);

        // Si cambia la activa antes de soltar, no se mueve la que ocupa su lugar.
        m.press(2, 160.0, b.tabs[1].pill);
        m.drag_to(400.0, 1.0);
        assert_eq!(m.release(&b, 1, 99), None);
    }

    #[test]
    fn wide_tab_uses_neighbour_centres_and_keeps_the_grab_offset() {
        let mut b = bar(3);
        b.tabs[1].pill.w += 90.0;
        b.tabs[2].pill.x += 90.0;
        b.new_space.x += 90.0;
        let tabs = [info(1, false), info(2, true), info(3, false)];
        let mut m = TabMotion::default();
        let now = Instant::now();
        m.press(2, 124.0, b.tabs[1].pill);
        // La primera acaba en 110 y tiene el centro en 60.
        for (x, left, slot) in [(71.0, 61.0, 114.0), (69.0, 59.0, 10.0), (-50.0, 10.0, 10.0), (600.0, 218.0, 218.0)] {
            m.drag_to(x, 1.0);
            let shown = m.update(&b, &tabs, None, true, now);
            assert_eq!(shown.placeholder.unwrap().x, slot);
            assert_eq!(shown.highlight.unwrap().x, left);
            assert_eq!(shown.tabs[1].pill.x, left);
            assert_eq!(shown.new_space, b.new_space);
        }
        assert_eq!(m.release(&b, 1, 2), Some(2));
    }

    #[test]
    fn neighbours_slide_and_the_dragged_tab_settles_after_drop() {
        let b = bar(3);
        let mut tabs = [info(1, false), info(2, false), info(3, true)];
        let mut m = TabMotion::default();
        let t = Instant::now();
        m.update(&b, &tabs, None, false, t);
        m.press(3, 268.0, b.tabs[2].pill);
        m.drag_to(80.0, 1.0);
        let start = m.update(&b, &tabs, None, false, t);
        assert_eq!(start.tabs[0].pill.x, 10.0);
        assert_eq!(start.highlight.unwrap().x, 30.0);
        let t = t + Duration::from_secs(1);
        let held = m.update(&b, &tabs, None, false, t);
        assert_eq!(held.tabs[0].pill.x, 114.0);
        assert_eq!(held.tabs[1].pill.x, 218.0);
        assert_eq!(m.release(&b, 2, 3), Some(0));
        tabs.rotate_right(1);
        let drop = m.update(&b, &tabs, None, false, t);
        assert!(drop.lifted && drop.placeholder.is_none());
        assert_eq!(drop.tabs[0].pill.x, 30.0);
        let end = m.update(&b, &tabs, None, false, t + Duration::from_secs(1));
        assert!(!end.lifted);
        assert_eq!(end.highlight, Some(b.tabs[0].pill));
        assert_eq!(end.tabs[0].info.key, 3);
    }

    #[test]
    fn a_new_tab_grows_in_and_pushes_the_plus() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        let one = [info(1, true)];
        let s = m.update(&bar(1), &one, None, false, t0);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.new_space.x, 114.0);

        let two = [info(1, false), info(2, true)];
        let t1 = t0 + Duration::from_millis(16);
        let s = m.update(&bar(2), &two, None, false, t1);
        // Recién creada: aún sin ancho, no se dibuja; el `+` sigue donde estaba.
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.new_space.x, 114.0);
        let mid = m.update(&bar(2), &two, None, false, t1 + Duration::from_millis(60));
        let new = mid.tabs.iter().find(|t| t.info.key == 2).unwrap();
        assert!(new.pill.w > 0.0 && new.pill.w < 100.0, "{:?}", new.pill);
        assert_eq!(new.pill.x, 114.0);
        assert!(new.alpha > 0.0 && new.alpha < 1.0);
        assert!(mid.new_space.x > 114.0 && mid.new_space.x < 218.0);
        // El resaltado va de la primera hacia la nueva.
        let h = mid.highlight.unwrap();
        assert!(h.x > 10.0 && h.x < 114.0, "{h:?}");
        assert!(m.moving(t1 + Duration::from_millis(60)));
        let end = m.update(&bar(2), &two, None, false, t1 + Duration::from_secs(1));
        assert_eq!(end.new_space.x, 218.0);
        assert_eq!(end.highlight, Some(Rect::new(114.0, 4.0, 100.0, 30.0)));
        assert!(!m.moving(t1 + Duration::from_secs(1)));
    }

    #[test]
    fn a_closed_tab_shrinks_where_it_was() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        let three = [info(1, true), info(2, false), info(3, false)];
        m.update(&bar(3), &three, None, false, t0);
        let two = [info(1, true), info(3, false)];
        let t1 = t0 + Duration::from_millis(50);
        m.update(&bar(2), &two, None, false, t1);
        let mid = m.update(&bar(2), &two, None, false, t1 + Duration::from_millis(60));
        let keys: Vec<u64> = mid.tabs.iter().map(|t| t.info.key).collect();
        assert_eq!(keys, [1, 2, 3], "la que se va sigue en su sitio");
        let gone = &mid.tabs[1];
        assert!(gone.index.is_none() && gone.pill.w < 100.0 && gone.alpha < 1.0);
        let third = &mid.tabs[2];
        assert!(third.pill.x > 114.0 && third.pill.x < 218.0, "{:?}", third.pill);
        let end = m.update(&bar(2), &two, None, false, t1 + Duration::from_secs(1));
        assert_eq!(end.tabs.len(), 2);
        assert_eq!(end.tabs[1].pill.x, 114.0);
        assert_eq!(end.tabs[1].index, Some(1));
    }

    #[test]
    fn resizing_the_window_does_not_animate() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        let one = [info(1, true)];
        m.update(&bar(1), &one, None, false, t0);
        let mut wide = bar(1);
        wide.strip.w = 1190.0;
        wide.tabs[0].pill.w = 160.0;
        let s = m.update(&wide, &one, None, false, t0 + Duration::from_millis(10));
        assert_eq!(s.tabs[0].pill.w, 160.0);
        assert!(!m.moving(t0 + Duration::from_millis(10)));
    }

    #[test]
    fn hover_fades_in() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        let one = [info(1, true)];
        m.update(&bar(1), &one, None, false, t0);
        let s = m.update(&bar(1), &one, Some(0), false, t0 + Duration::from_millis(10));
        assert!(s.tabs[0].hover < 0.5);
        let s = m.update(&bar(1), &one, Some(0), false, t0 + Duration::from_millis(500));
        assert_eq!(s.tabs[0].hover, 1.0);
    }
}
