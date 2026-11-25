//! Transiciones de la distribución de la pestaña: al dividir, cerrar, ampliar, plegar o abrir
//! un panel, cada uno va de donde estaba a donde le toca en vez de saltar. Arrastrar un divisor
//! o cambiar el tamaño de la ventana no se anima (se sigue al ratón).
//!
//! El programa ya tiene su tamaño nuevo desde el primer frame: lo que se mueve es la caja en la
//! que se ve, con el contenido anclado arriba a la izquierda y recortado a ella (`Frame::set_clip`).
//! Un panel que se pliega se funde con su tira, y uno que aparece, entra con un fundido.
//! Con «Reducir movimiento» en Accesibilidad, no se anima nada.

use super::*;
use objc2_app_kit::NSWorkspace;

/// Lo que dura una transición.
const DURATION: Duration = Duration::from_millis(220);

/// `DURATION`, o los milisegundos de `MIDTERM_ANIM_MS` (para ver los pasos al probarlo).
fn duration() -> Duration {
    static MS: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    MS.get_or_init(|| std::env::var("MIDTERM_ANIM_MS").ok()?.parse().ok()).map_or(DURATION, Duration::from_millis)
}
/// Cada cuánto se pinta un paso, como mucho.
const FRAME: Duration = Duration::from_millis(8);

pub(super) struct LayoutAnim {
    /// Cómo se veía cada panel al empezar: caja y si estaba plegado.
    from: Vec<(usize, Rect, bool)>,
    start: Instant,
}

/// Un panel tal como se dibuja en este frame. Mientras se pliega o se abre hay dos: el
/// contenido y la tira, cada uno con su opacidad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PaneJob {
    pub(super) id: usize,
    /// Donde se dibuja: el tamaño es el del programa y la esquina, la de la caja de ahora.
    pub(super) rect: Rect,
    pub(super) folded: bool,
    /// Caja de ahora, a la que se recorta (`None`: sin animación).
    pub(super) clip: Option<Rect>,
    pub(super) alpha: f32,
}

fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rect::new(m(a.x, b.x), m(a.y, b.y), m(a.w, b.w), m(a.h, b.h))
}

/// Sale rápido y frena al llegar.
fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3)
}

/// Los paneles de `to` (con su caja final y si quedan plegados) a la altura `t` (0 a 1, ya
/// suavizada) de la transición desde `from`. `fixed`: paneles que no se animan (las páginas
/// web, que son vistas de AppKit y se relayoutearían en cada paso).
fn jobs(
    from: &[(usize, Rect, bool)],
    to: &[(usize, Rect, bool)],
    t: f32,
    fixed: &dyn Fn(usize) -> bool,
) -> Vec<PaneJob> {
    let shared = to.iter().any(|(id, ..)| from.iter().any(|(f, ..)| f == id));
    let mut out = Vec::with_capacity(to.len() + 2);
    for &(id, end, folded) in to {
        let still = PaneJob { id, rect: end, folded, clip: None, alpha: 1.0 };
        let Some(&(_, start, was_folded)) = from.iter().find(|(f, ..)| *f == id) else {
            // Nuevo: entra con un fundido (si no es otra pestaña entera, que sale sin más).
            out.push(PaneJob { alpha: if shared { t } else { 1.0 }, ..still });
            continue;
        };
        if fixed(id) || t >= 1.0 {
            out.push(still);
            continue;
        }
        let now = lerp(start, end, t);
        let at = |size: Rect| Rect::new(now.x, now.y, size.w, size.h);
        if was_folded == folded {
            out.push(PaneJob { id, rect: at(end), folded, clip: Some(now), alpha: 1.0 });
        } else {
            // Se pliega o se abre: el contenido (con el tamaño que tiene el programa: el de antes
            // si se pliega, que plegado no cambia) y la tira se funden.
            let (content, strip) = if folded { (start, end) } else { (end, start) };
            let shown = if folded { 1.0 - t } else { t };
            out.push(PaneJob { id, rect: at(content), folded: false, clip: Some(now), alpha: shown });
            out.push(PaneJob { id, rect: at(strip), folded: true, clip: Some(now), alpha: 1.0 - shown });
        }
    }
    out
}

impl App {
    /// Antes de un cambio de la distribución que se debe animar: apunta cómo se ve ahora (si ya
    /// había una transición, donde iba, para seguir desde ahí sin saltos).
    pub(super) fn animate_layout(&mut self) {
        if self.occluded || self.gfx.is_none() || NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
            self.layout_anim = None;
            return;
        }
        // De un panel que se funde con su tira, lo que más se ve.
        let mut from: Vec<(usize, Rect, bool)> = Vec::new();
        let mut seen: Vec<(usize, f32)> = Vec::new();
        for j in self.pane_jobs() {
            let item = (j.id, j.clip.unwrap_or(j.rect), j.folded);
            match seen.iter().position(|(id, _)| *id == j.id) {
                Some(i) if seen[i].1 < j.alpha => {
                    seen[i].1 = j.alpha;
                    from[i] = item;
                },
                Some(_) => {},
                None => {
                    seen.push((j.id, j.alpha));
                    from.push(item);
                },
            }
        }
        self.layout_anim = Some(LayoutAnim { from, start: Instant::now() });
        self.layout_anim_pending = true;
    }

    /// Tras `relayout`: si la transición apuntada no mueve nada, se olvida.
    pub(super) fn settle_layout_anim(&mut self) {
        if !std::mem::take(&mut self.layout_anim_pending) {
            return;
        }
        let Some(anim) = &mut self.layout_anim else { return };
        let to = self.layout.panes.iter().map(|(id, r)| (*id, *r, self.layout.folded.contains(id)));
        let changed = to.clone().any(|(id, r, f)| anim.from.iter().any(|&(i, fr, ff)| i == id && (fr != r || ff != f)));
        let shared = to.clone().filter(|(id, ..)| anim.from.iter().any(|(i, ..)| i == id)).count();
        // Otra pestaña entera (aunque se traiga un panel fijado que flota) sale sin transición.
        let floating = |id: usize| self.layout.floats.iter().any(|g| g.id == id);
        let tiled = to.clone().any(|(id, ..)| !floating(id) && anim.from.iter().any(|(i, ..)| *i == id));
        if tiled && (changed || (shared > 0 && shared < self.layout.panes.len())) {
            anim.start = Instant::now();
        } else {
            self.layout_anim = None;
        }
    }

    /// Lo que se dibuja de cada panel en este frame (ver `PaneJob`).
    pub(super) fn pane_jobs(&self) -> Vec<PaneJob> {
        let to: Vec<_> = self.layout.panes.iter().map(|(id, r)| (*id, *r, self.layout.folded.contains(id))).collect();
        let t = self.layout_anim.as_ref().map(|a| ease_out(a.start.elapsed().as_secs_f32() / duration().as_secs_f32()));
        match (&self.layout_anim, t) {
            (Some(anim), Some(t)) if t < 1.0 => jobs(&anim.from, &to, t, &|id| self.webs.contains_key(&id)),
            _ => to.into_iter().map(|(id, rect, folded)| PaneJob { id, rect, folded, clip: None, alpha: 1.0 }).collect(),
        }
    }

    /// Las líneas entre los paneles mientras se mueven: el borde derecho y el de abajo de cada
    /// caja que no toque el de la zona de los paneles.
    pub(super) fn moving_dividers(&self, jobs: &[PaneJob]) -> Vec<Divider> {
        let (c, gap) = (self.layout.content, self.layout.sizes.gap);
        let mut out = Vec::new();
        // Los que flotan llevan su marco: sin líneas.
        let floating = |id: usize| self.layout.floats.iter().any(|g| g.id == id);
        for j in jobs.iter().filter(|j| j.alpha >= 0.5 && !floating(j.id)) {
            let r = j.clip.unwrap_or(j.rect);
            if r.x + r.w + gap < c.x + c.w - 0.5 {
                let line = Rect::new(r.x + r.w, r.y, gap, r.h);
                out.push(Divider { rect: line, area: c, horizontal: true, index: Divider::FIXED });
            }
            if r.y + r.h + gap < c.y + c.h - 0.5 {
                let line = Rect::new(r.x, r.y + r.h, r.w, gap);
                out.push(Divider { rect: line, area: c, horizontal: false, index: Divider::FIXED });
            }
        }
        out
    }

    /// Un frame por paso mientras dura la transición, y el último para dejarlo quieto.
    pub(super) fn layout_anim_wake(&mut self) -> Option<Instant> {
        let anim = self.layout_anim.as_ref()?;
        self.redraw();
        if anim.start.elapsed() >= duration() {
            self.layout_anim = None;
            return None;
        }
        Some(Instant::now() + FRAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, w: f32) -> Rect {
        Rect::new(x, 0.0, w, 100.0)
    }

    #[test]
    fn panes_move_from_where_they_were() {
        let from = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let to = [(1, r(0.0, 200.0), false)];
        let half = jobs(&from, &to, 0.5, &|_| false);
        assert_eq!(half.len(), 1);
        // Crece de 100 a 200: a medio camino se ve hasta 150, con el contenido ya a 200.
        assert_eq!(half[0].clip, Some(r(0.0, 150.0)));
        assert_eq!(half[0].rect, r(0.0, 200.0));
        let done = jobs(&from, &to, 1.0, &|_| false);
        assert_eq!(done[0].clip, None);
    }

    #[test]
    fn folding_crossfades_content_and_strip() {
        let from = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let to = [(1, r(0.0, 8.0), true), (2, r(9.0, 191.0), false)];
        let j = jobs(&from, &to, 0.25, &|_| false);
        let one: Vec<_> = j.iter().filter(|j| j.id == 1).collect();
        assert_eq!(one.len(), 2);
        // El contenido conserva el tamaño del programa (plegado no cambia) y se va apagando.
        let content = one.iter().find(|j| !j.folded).unwrap();
        assert_eq!(content.rect.w, 100.0);
        assert_eq!(content.alpha, 0.75);
        let strip = one.iter().find(|j| j.folded).unwrap();
        assert_eq!(strip.rect.w, 8.0);
        assert_eq!(strip.alpha, 0.25);
    }

    #[test]
    fn unfolding_keeps_the_strip_at_its_width() {
        let from = [(1, r(0.0, 8.0), true), (2, r(9.0, 191.0), false)];
        let to = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let j = jobs(&from, &to, 0.5, &|_| false);
        let strip = j.iter().find(|j| j.id == 1 && j.folded).unwrap();
        assert_eq!(strip.rect.w, 8.0);
        let content = j.iter().find(|j| j.id == 1 && !j.folded).unwrap();
        assert_eq!(content.rect.w, 100.0);
    }

    #[test]
    fn new_panes_fade_in_but_other_tabs_do_not() {
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let j = jobs(&from, &to, 0.4, &|_| false);
        assert_eq!(j.iter().find(|j| j.id == 2).unwrap().alpha, 0.4);
        let other_tab = [(7, r(0.0, 200.0), false)];
        let j = jobs(&other_tab, &to, 0.4, &|_| false);
        assert!(j.iter().all(|j| j.alpha == 1.0 && j.clip.is_none()));
    }

    #[test]
    fn web_pages_jump_to_their_place() {
        let from = [(1, r(0.0, 100.0), false)];
        let to = [(1, r(0.0, 200.0), false)];
        let j = jobs(&from, &to, 0.5, &|id| id == 1);
        assert_eq!(j[0].clip, None);
        assert_eq!(j[0].rect, r(0.0, 200.0));
    }
}
