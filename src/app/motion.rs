//! Transiciones de la distribución de la pestaña: al dividir, cerrar, ampliar, plegar o abrir
//! un panel, cada uno va de donde estaba a donde le toca en vez de saltar. Arrastrar un divisor
//! o cambiar el tamaño de la ventana no se anima (se sigue al ratón).
//!
//! El programa ya tiene su tamaño nuevo desde el primer frame: lo que se mueve es la caja en la
//! que se ve, con el contenido anclado arriba a la izquierda y recortado a ella (`Frame::set_clip`).
//! Un panel que se pliega se funde con su tira, y uno que aparece, entra con un fundido.
//! Con «Reducir movimiento» en Accesibilidad, no se anima nada.

use super::*;

/// Lo que dura una transición (`anim::MOVE`; a cámara lenta con `MIDTERM_ANIM_MS`).
fn duration() -> Duration {
    crate::anim::MOVE.mul_f32(crate::anim::slow())
}
use crate::anim::{ease_out, FRAME};

/// Lo que se desplaza el contenido al cambiar de espacio, en puntos: lo justo para que se note
/// hacia dónde se va.
const SPACE_SHIFT_PT: f32 = 36.0;
/// Al cambiar de espacio, el que se deja se va en el primer tramo (hasta `SPACE_OUT` del tiempo)
/// y el nuevo entra a partir de `SPACE_IN`: solo coinciden cuando los dos están casi apagados.
/// Fundidos a la vez, se leían dos terminales uno encima de otro.
const SPACE_OUT: f32 = 0.4;
const SPACE_IN: f32 = 0.25;

/// Cambiando de espacio: el que se deja se va hacia un lado y se apaga, y el nuevo entra desde
/// el otro encendiéndose (`SpaceAnim::shift`).
pub(super) struct SpaceAnim {
    /// Cómo se veían los paneles del que se deja, y sus tarjetas y flotantes.
    from: Vec<PaneJob>,
    pub(super) cards: Vec<floatglue::FloatGeom>,
    pub(super) floats: Vec<floatglue::FloatGeom>,
    /// 1: el nuevo está a la derecha en la barra (entra por la derecha); -1: a la izquierda.
    dir: f32,
    /// Donde se ve lo que se mueve (bajo la barra de pestañas y a la derecha de la lateral): no
    /// se sale de ahí.
    pub(super) stage: Rect,
    start: Instant,
}

impl SpaceAnim {
    /// Avance (0 a 1, sin suavizar).
    fn progress(&self) -> f32 {
        self.start.elapsed().as_secs_f32() / duration().as_secs_f32()
    }

    /// Mueve y funde `to` (los paneles del espacio nuevo) y pone delante, para que queden debajo,
    /// los del viejo que aún existen (`exists`). Los que están en los dos (los fijados en todos
    /// los espacios) se quedan quietos; los de `fixed` (páginas web: vistas de AppKit, encima de
    /// todo, que se saldrían del escenario) solo se funden. Devuelve cuántos del viejo van delante.
    fn shift(
        &self,
        to: &mut Vec<PaneJob>,
        shift: f32,
        fixed: &dyn Fn(usize) -> bool,
        exists: &dyn Fn(usize) -> bool,
    ) -> usize {
        let t = self.progress();
        if t >= 1.0 {
            return 0;
        }
        use crate::anim::{ease_in_out, ease_out};
        let (out, inn) = ((t / SPACE_OUT).min(1.0), ((t - SPACE_IN) / (1.0 - SPACE_IN)).clamp(0.0, 1.0));
        let stage = self.stage;
        let moved = |j: &PaneJob, dx: f32, alpha: f32| {
            let c = j.clip.unwrap_or(j.rect);
            let (x0, x1) = ((c.x + dx).max(stage.x), (c.x + dx + c.w).min(stage.x + stage.w));
            let (y0, y1) = (c.y.max(stage.y), (c.y + c.h).min(stage.y + stage.h));
            PaneJob {
                rect: Rect::new(j.rect.x + dx, j.rect.y, j.rect.w, j.rect.h),
                clip: Some(Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))),
                alpha: j.alpha * alpha,
                ..*j
            }
        };
        let stays = |id: usize| self.from.iter().any(|f| f.id == id);
        let dx = |id: usize, d: f32| if fixed(id) { 0.0 } else { d };
        for j in to.iter_mut().filter(|j| !stays(j.id)) {
            let e = ease_out(inn);
            *j = moved(j, dx(j.id, self.dir * shift * (1.0 - e)), e);
        }
        let old: Vec<PaneJob> = self
            .from
            .iter()
            .filter(|f| exists(f.id) && !to.iter().any(|j| j.id == f.id))
            .map(|f| moved(f, dx(f.id, -self.dir * shift * ease_out(out)), 1.0 - ease_in_out(out)))
            .collect();
        let n = old.len();
        to.splice(0..0, old);
        n
    }

    /// ¿Se veía `id` en el espacio que se deja?
    pub(super) fn left(&self, id: usize) -> bool {
        self.from.iter().any(|j| j.id == id)
    }

    /// Las tarjetas y flotantes del espacio que se deja, para dibujar sus marcos.
    pub(super) fn left_behind(&self) -> impl Iterator<Item = &floatglue::FloatGeom> {
        self.cards.iter().chain(&self.floats)
    }
}

/// Un panel recién cerrado mientras se va (ver `jobs` y `SpaceAnim`): su terminal, si lo era
/// (el proceso ya ha recibido el cierre al soltarlo), su tarjeta y lo que enseñaba su cabecera.
pub(super) struct Dying {
    pub(super) id: usize,
    pub(super) pane: Option<Pane>,
    /// Su pantalla de inicio, si la tenía: se va con ella (no con la terminal de debajo).
    pub(super) home: Option<crate::home::Home>,
    /// Su página, si era un navegador (`web_closed`): la vista sigue a la tarjeta que se va.
    pub(super) web: Option<crate::webpane::WebPane>,
    pub(super) card: Option<floatglue::FloatGeom>,
    pub(super) label: (String, Option<crate::agents::Agent>, crate::icons::Icon),
}

pub(super) struct LayoutAnim {
    /// Cómo se veía cada panel al empezar: caja y si estaba plegado.
    from: Vec<(usize, Rect, bool)>,
    /// Los que flotaban al empezar: si vuelven a la cuadrícula, van por encima de las demás
    /// tarjetas mientras llegan (`lifted`).
    floated: Vec<usize>,
    start: Instant,
}

/// Abriendo o cerrando la barra lateral: su borde y el principio de la barra de pestañas van de
/// donde estaban a donde les toca, con la misma curva que los paneles (`animate_layout`).
pub(super) struct SideAnim {
    from_w: f32,
    from_inset: f32,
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

/// Lo que hay del marco de una tarjeta (`floatglue::FloatGeom::card`) a su contenido: la
/// cabecera arriba y el borde a los lados y abajo. Sin tarjetas (la pantalla de inicio), `None`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Inset {
    pub(super) head: f32,
    pub(super) line: f32,
}

impl Inset {
    fn outer(self, body: Rect) -> Rect {
        Rect::new(body.x - self.line, body.y - self.head, body.w + 2.0 * self.line, body.h + self.head + self.line)
    }

    fn inner(self, frame: Rect) -> Rect {
        let (w, h) = ((frame.w - 2.0 * self.line).max(0.0), (frame.h - self.head - self.line).max(0.0));
        Rect::new(frame.x + self.line, frame.y + self.head, w, h)
    }
}

fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rect::new(m(a.x, b.x), m(a.y, b.y), m(a.w, b.w), m(a.h, b.h))
}

/// De dónde sale un panel nuevo que acaba en `end`: una franja sin grosor en el borde que da hacia
/// él del panel que le cede el sitio (el que antes ocupaba más de su caja y sigue estando). `None`
/// si no se lo quita a nadie.
fn seed(from: &[(usize, Rect, bool)], to: &[(usize, Rect, bool)], end: Rect, folded: bool) -> Option<Rect> {
    let overlap = |a: Rect, b: Rect| {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    };
    let (start, after) = from
        .iter()
        .filter_map(|&(id, r, _)| Some((r, to.iter().find(|(t, ..)| *t == id)?.1)))
        .map(|(r, after)| (overlap(r, end), r, after))
        .filter(|(o, ..)| *o > 0.0)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, r, after)| (r, after))?;
    // Una tira plegada solo cambia de ancho: crece desde su sitio.
    let (cx, cy) = (end.x + end.w / 2.0, end.y + end.h / 2.0);
    let beside = folded || cx >= after.x + after.w || cx <= after.x;
    Some(if beside {
        let x = if cx >= after.x + after.w { start.x + start.w } else { start.x };
        Rect::new(x, end.y, 0.0, end.h)
    } else {
        let y = if cy >= after.y + after.h { start.y + start.h } else { start.y };
        Rect::new(end.x, y, end.w, 0.0)
    })
}

/// Adónde va un panel que se cierra y estaba en `start`: una franja sin grosor en el borde lejano
/// del panel que se queda con su sitio (al revés que `seed`). `None` si nadie lo ocupa.
fn sink(from: &[(usize, Rect, bool)], to: &[(usize, Rect, bool)], start: Rect) -> Option<Rect> {
    let overlap = |a: Rect, b: Rect| {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    };
    let (before, after) = to
        .iter()
        .filter_map(|&(id, end, _)| Some((from.iter().find(|(f, ..)| *f == id)?.1, end)))
        .map(|(before, after)| (overlap(start, after), before, after))
        .filter(|(o, ..)| *o > 0.0)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, b, a)| (b, a))?;
    let (cx, cy) = (start.x + start.w / 2.0, start.y + start.h / 2.0);
    Some(if cx >= before.x + before.w {
        Rect::new(after.x + after.w, start.y, 0.0, start.h)
    } else if cx <= before.x {
        Rect::new(after.x, start.y, 0.0, start.h)
    } else if cy >= before.y + before.h {
        Rect::new(start.x, after.y + after.h, start.w, 0.0)
    } else {
        Rect::new(start.x, after.y, start.w, 0.0)
    })
}

/// Los paneles de `to` (con su caja final y si quedan plegados) a la altura `t` (0 a 1, ya
/// suavizada) de la transición desde `from`. Lo que se mueve tiene ya su tamaño final, y lo que
/// no cubre de su caja es de su color de fondo, salvo lo que diga `fit` (las páginas web, `Fit`).
/// `card`: lo que va del marco
/// de una tarjeta a su contenido (las tiras plegadas no tienen: su caja es el marco). `pills`:
/// los que flotan plegados en píldora, con la caja de contenido (sin alto) que le toca a su marco.
/// El tamaño de un panel mientras se mueve (`jobs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Fit {
    /// Ya el final: terminales, y páginas con color de fondo que no se pueden maquetar a otro
    /// tamaño que el de la vista (lo que no cubren de su caja se pinta de su color).
    End,
    /// El mayor de los dos, recortado a lo que se ve: páginas que se maquetan ya al tamaño final
    /// dentro de esa caja (`WebView::fix_layout`), con lo que sobra de su color.
    Larger,
    /// Creciendo, ya el final; encogiendo, el que se ve en cada momento (WebKit vuelve a maquetar
    /// en cada frame, como Safari al cambiar el tamaño de la ventana; encogiendo nunca deja hueco).
    /// Páginas sin color de fondo (una imagen, un degradado): no se puede pintar lo que sobra.
    Live,
}

fn jobs(
    from: &[(usize, Rect, bool)],
    to: &[(usize, Rect, bool)],
    pills: &[(usize, Rect)],
    t: f32,
    fit: &dyn Fn(usize) -> Fit,
    card: Option<Inset>,
) -> Vec<PaneJob> {
    let shared = to.iter().any(|(id, ..)| from.iter().any(|(f, ..)| f == id));
    let mut out = Vec::with_capacity(to.len() + 2);
    // Los que se van (cerrados), delante para quedar debajo: se pliegan hacia el borde del que
    // ocupa su sitio, con los bordes juntos, y se apagan; sin nadie que lo ocupe, solo se apagan.
    if shared && t < 1.0 {
        let gone = |f: usize| !to.iter().any(|(id, ..)| *id == f) && !pills.iter().any(|(id, _)| *id == f);
        for &(id, start, was_folded) in from.iter().filter(|(f, _, folded)| !*folded && gone(*f)) {
            let now = sink(from, to, start).map_or(start, |end| lerp(start, end, t));
            let rect = Rect::new(now.x, now.y, start.w, start.h);
            out.push(PaneJob { id, rect, folded: was_folded, clip: Some(now), alpha: 1.0 - t * t });
        }
    }
    for &(id, end, folded) in to {
        let still = PaneJob { id, rect: end, folded, clip: None, alpha: 1.0 };
        if t >= 1.0 {
            out.push(still);
            continue;
        }
        let Some(&(_, start, was_folded)) = from.iter().find(|(f, ..)| *f == id) else {
            // Nuevo (si no es otra pestaña entera, que sale sin más): nace en el borde del panel
            // que le cede el sitio y crece mientras ese encoge, con los bordes siempre juntos; si
            // no le quita sitio a nadie (flota), entra con un fundido.
            if !shared {
                out.push(still);
            } else if let Some(seed) = seed(from, to, end, folded) {
                let now = lerp(seed, end, t);
                let rect = Rect::new(now.x, now.y, end.w, end.h);
                out.push(PaneJob { id, rect, folded, clip: Some(now), alpha: (t * 2.0).min(1.0) });
            } else {
                out.push(PaneJob { alpha: t, ..still });
            }
            continue;
        };
        let now = lerp(start, end, t);
        let at = |size: Rect| Rect::new(now.x, now.y, size.w, size.h);
        if was_folded == folded {
            let size = match fit(id) {
                Fit::End => end,
                Fit::Larger => Rect::new(0.0, 0.0, start.w.max(end.w), start.h.max(end.h)),
                Fit::Live => Rect::new(0.0, 0.0, now.w.max(end.w), now.h.max(end.h)),
            };
            out.push(PaneJob { id, rect: at(size), folded, clip: Some(now), alpha: 1.0 });
        } else {
            // Se pliega o se abre: la tarjeta se encoge hasta ser la tira (o crece desde ella) y
            // las dos se funden, con la misma caja. El contenido (con el tamaño que tiene el
            // programa: el de antes si se pliega, que plegado no cambia) se apaga antes y se
            // enciende después, para no verlo apretado en la tira.
            let content = if folded { start } else { end };
            let shown = if folded { 1.0 - t } else { t };
            let frame_of = |r: Rect, strip: bool| card.filter(|_| !strip).map_or(r, |c| c.outer(r));
            let frame = lerp(frame_of(start, was_folded), frame_of(end, folded), t);
            let body = card.map_or(frame, |c| c.inner(frame));
            let rect = Rect::new(body.x, body.y, content.w, content.h);
            out.push(PaneJob { id, rect, folded: false, clip: Some(body), alpha: shown * shown * shown });
            out.push(PaneJob { id, rect: frame, folded: true, clip: Some(frame), alpha: 1.0 - shown });
        }
    }
    // Los que pasan a píldora se encogen hasta ella (su marco acaba siendo la píldora) mientras
    // el contenido se apaga. Al abrirla es al revés, como cualquier panel que se mueve: el que
    // estaba en píldora viene de ella (`from`).
    for &(id, pill) in pills.iter().filter(|_| shared && t < 1.0) {
        let Some(&(_, start, _)) = from.iter().find(|(f, ..)| *f == id) else { continue };
        if start == pill {
            continue;
        }
        let now = lerp(start, pill, t);
        let rect = Rect::new(now.x, now.y, start.w, start.h);
        out.push(PaneJob { id, rect, folded: false, clip: Some(now), alpha: (1.0 - t) * (1.0 - t) });
    }
    out
}

impl App {
    /// Antes de un cambio de la distribución que se debe animar: apunta cómo se ve ahora (si ya
    /// había una transición, donde iba, para seguir desde ahí sin saltos).
    pub(super) fn animate_layout(&mut self) {
        if self.occluded || self.gfx.is_none() || crate::anim::reduced() {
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
        for (id, pill) in self.pill_bodies() {
            if !seen.iter().any(|(s, _)| *s == id) {
                from.push((id, pill, false));
            }
        }
        // La pantalla de inicio que se va no tenía tarjeta (va a todo lo ancho, desde la barra):
        // la del terminal sale de una que llena ese sitio, con la cabecera justo debajo de la
        // barra (y no encima de ella, tapando la pestaña).
        let homeless = self
            .home_leaving
            .as_ref()
            .filter(|h| h.3)
            .map(|h| h.0)
            .filter(|id| !self.layout.cards.iter().any(|g| g.id == *id));
        if let (Some(id), Some(inset)) = (homeless, self.card_inset()) {
            for f in from.iter_mut().filter(|f| f.0 == id && !f.2) {
                f.1 = inset.inner(f.1);
            }
        }
        let floated = self.layout.floats.iter().map(|g| g.id).collect();
        self.layout_anim = Some(LayoutAnim { from, floated, start: Instant::now() });
        self.layout_anim_pending = true;
    }

    /// Tras `relayout`: si la transición apuntada no mueve nada, se olvida.
    pub(super) fn settle_layout_anim(&mut self) {
        if !std::mem::take(&mut self.layout_anim_pending) {
            return;
        }
        let pills = self.pill_bodies();
        let Some(anim) = &mut self.layout_anim else { return };
        let to = self.layout.panes.iter().map(|(id, r)| (*id, *r, self.layout.folded.contains(id)));
        let changed = to.clone().any(|(id, r, f)| anim.from.iter().any(|&(i, fr, ff)| i == id && (fr != r || ff != f)));
        let added = to.clone().any(|(id, ..)| !anim.from.iter().any(|(i, ..)| *i == id));
        // Uno que pasa a píldora (o una píldora que cambia de sitio).
        let pilled = pills.into_iter().any(|(id, r)| anim.from.iter().any(|&(i, fr, _)| i == id && fr != r));
        // Otra pestaña entera (aunque se traiga un panel fijado que flota) sale sin transición.
        let floating = |id: usize| self.layout.floats.iter().any(|g| g.id == id);
        let tiled = to.clone().any(|(id, ..)| !floating(id) && anim.from.iter().any(|(i, ..)| *i == id));
        if tiled && (changed || added || pilled) {
            anim.start = Instant::now();
        } else {
            self.layout_anim = None;
        }
    }

    /// Las tarjetas que dejaron de flotar en esta transición: pasan por encima de las otras
    /// hasta su sitio, como cuando flotaban (si no, el texto de las de debajo se pinta encima).
    pub(super) fn lifted(&self) -> Vec<usize> {
        let Some(anim) = &self.layout_anim else { return Vec::new() };
        anim.floated.iter().copied().filter(|id| self.layout.cards.iter().any(|g| g.id == *id)).collect()
    }

    /// Los paneles que flotan en píldora, con la caja de contenido que corresponde a su marco
    /// (sin alto, al pie de la cabecera): de ahí salen al abrirla y ahí acaban al plegarla.
    fn pill_bodies(&self) -> Vec<(usize, Rect)> {
        let inset = self.card_inset();
        let floats = self.layout.floats.iter().filter(|g| g.pill);
        floats.map(|g| (g.id, inset.map_or(g.frame, |c| c.inner(g.frame)))).collect()
    }

    /// Lo que se dibuja de cada panel en este frame (ver `PaneJob`).
    pub(super) fn pane_jobs(&self) -> Vec<PaneJob> {
        self.pane_jobs_split().0
    }

    /// Como `pane_jobs`, y cuántos de delante son del espacio que se deja (`SpaceAnim`).
    pub(super) fn pane_jobs_split(&self) -> (Vec<PaneJob>, usize) {
        let to: Vec<_> = self.layout.panes.iter().map(|(id, r)| (*id, *r, self.layout.folded.contains(id))).collect();
        let t = self.layout_anim.as_ref().map(|a| ease_out(a.start.elapsed().as_secs_f32() / duration().as_secs_f32()));
        let mut out = match (&self.layout_anim, t) {
            (Some(anim), Some(t)) if t < 1.0 => {
                let fit = |id| match self.webs.get(&id).map(|w| w.view.as_ref()) {
                    None => Fit::End,
                    Some(Some(v)) if v.page_color().is_none() => Fit::Live,
                    Some(Some(v)) if !v.can_fix_layout() => Fit::End,
                    Some(_) => Fit::Larger,
                };
                jobs(&anim.from, &to, &self.pill_bodies(), t, &fit, self.card_inset())
            },
            _ => {
                to.into_iter().map(|(id, rect, folded)| PaneJob { id, rect, folded, clip: None, alpha: 1.0 }).collect()
            },
        };
        // Los que se van al cerrarlos van delante (`jobs`).
        let leaving = out.iter().take_while(|j| self.layout.rect_of(j.id).is_none()).count();
        let Some(sa) = &self.space_anim else { return (out, leaving) };
        let shift = (SPACE_SHIFT_PT * self.scale()).round();
        let exists = |id: usize| {
            self.panes.contains_key(&id)
                || self.smart.contains_key(&id)
                || self.homes.contains_key(&id)
                || self.webs.contains_key(&id)
                || self.dying.iter().any(|d| d.id == id && (d.pane.is_some() || d.home.is_some() || d.web.is_some()))
        };
        let n = sa.shift(&mut out, shift, &|id| self.webs.contains_key(&id), &exists);
        (out, n + leaving)
    }

    /// Antes de cambiar al espacio `to`: apunta cómo se ve el de ahora para irse de él.
    pub(super) fn animate_space(&mut self, to: usize) {
        if to == self.active || self.occluded || self.gfx.is_none() || crate::anim::reduced() {
            self.space_anim = None;
            return;
        }
        // Lo que se ve ahora del espacio actual (sin lo que quedara del anterior), donde se ve.
        let here = |id: usize| self.layout.panes.iter().any(|(p, _)| *p == id);
        let from = self.pane_jobs().into_iter().filter(|j| here(j.id)).collect();
        let dir = if to > self.active { 1.0 } else { -1.0 };
        let (cards, floats) = (self.layout.cards.clone(), self.layout.floats.clone());
        let Some(g) = &self.gfx else { return };
        let size = g.window.inner_size();
        let (side, top) = (self.sidebar_width(), self.layout.bar.as_ref().map_or(0.0, |b| b.height));
        let stage = Rect::new(side, top, (size.width as f32 - side).max(0.0), (size.height as f32 - top).max(0.0));
        self.space_anim = Some(SpaceAnim { from, cards, floats, dir, stage, start: Instant::now() });
        self.layout_anim = None;
    }

    /// Antes de quitar el panel `id` (que se cierra), lo guarda para dibujarlo mientras se va.
    pub(super) fn bury(&mut self, id: usize) {
        if self.occluded || self.gfx.is_none() || crate::anim::reduced() || self.layout.rect_of(id).is_none() {
            return;
        }
        let card = self.layout.cards.iter().chain(&self.layout.floats).find(|g| g.id == id).copied();
        let label = self.float_label(id);
        let pane = self.panes.remove(&id);
        let home = self.homes.remove(&id);
        self.dying.push(Dying { id, pane, home, web: None, card, label });
    }

    /// Suelta los paneles cerrados cuando ya no se dibujan (los que se pueden recuperar con
    /// deshacer siguen vivos un rato: ver `reopenglue`).
    pub(super) fn prune_dying(&mut self) {
        if self.layout_anim.is_none() && self.space_anim.is_none() {
            for d in std::mem::take(&mut self.dying) {
                self.closed.adopt(d.id, d.pane, d.home);
            }
        }
    }

    /// Abre o cierra la barra lateral con `change`, animándolo (`SideAnim`).
    pub(super) fn animate_sidebar(&mut self, change: impl FnOnce(&mut App)) {
        let from = self.side_shown().map_or((self.sidebar_width(), self.space_bar_inset()), |(w, inset, _)| (w, inset));
        self.animate_layout();
        change(self);
        let still = self.occluded || self.gfx.is_none() || crate::anim::reduced();
        let moved = (self.sidebar_width() - from.0).abs() > 0.5;
        self.side_anim =
            (!still && moved).then(|| SideAnim { from_w: from.0, from_inset: from.1, start: Instant::now() });
    }

    /// Con la barra lateral abriéndose o cerrándose: el ancho que se ve, dónde empieza la barra
    /// de pestañas y el ancho que tiene abierta.
    pub(super) fn side_shown(&self) -> Option<(f32, f32, f32)> {
        let a = self.side_anim.as_ref()?;
        let t = ease_out(a.start.elapsed().as_secs_f32() / duration().as_secs_f32());
        if t >= 1.0 {
            return None;
        }
        let (w, inset) = (self.sidebar_width(), self.space_bar_inset());
        let at = |a: f32, b: f32| a + (b - a) * t;
        Some((at(a.from_w, w).round(), at(a.from_inset, inset).round(), a.from_w.max(w)))
    }

    /// Una sola petición de frame aunque se muevan a la vez la barra, los paneles y la pestaña.
    pub(super) fn tick_motion(&mut self) {
        if self.space_anim.is_none() && self.layout_anim.is_none() && self.side_anim.is_none() {
            return;
        }
        if self.space_anim.as_ref().is_some_and(|a| a.progress() >= 1.0) {
            self.space_anim = None;
        }
        if self.layout_anim.as_ref().is_some_and(|a| a.start.elapsed() >= duration()) {
            self.layout_anim = None;
        }
        if self.side_shown().is_none() {
            self.side_anim = None;
        }
        if self.occluded {
            self.space_anim = None;
            self.layout_anim = None;
            self.side_anim = None;
        } else if self.space_anim.is_some() || self.layout_anim.is_some() || self.side_anim.is_some() {
            self.animate_after(FRAME);
        } else {
            self.redraw();
        }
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
        let half = jobs(&from, &to, &[], 0.5, &|_| Fit::End, None);
        assert_eq!(half.len(), 2);
        // Crece de 100 a 200: a medio camino se ve hasta 150, con el contenido ya a 200.
        let one = half.iter().find(|j| j.id == 1).unwrap();
        assert_eq!(one.clip, Some(r(0.0, 150.0)));
        assert_eq!(one.rect, r(0.0, 200.0));
        let done = jobs(&from, &to, &[], 1.0, &|_| Fit::End, None);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].clip, None);
    }

    #[test]
    fn a_closed_pane_folds_away_against_the_one_taking_its_place() {
        let from = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let to = [(1, r(0.0, 200.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &|_| Fit::End, None);
        // Va delante (debajo) y su borde izquierdo sigue al derecho del que crece (150).
        assert_eq!(j[0].id, 2);
        assert_eq!(j[0].clip, Some(r(150.5, 49.5)));
        assert_eq!(j[0].rect.w, 99.0, "el contenido con su tamaño");
        assert_eq!(j[0].alpha, 0.75);
        // Arriba de otro: se pliega hacia abajo.
        let from = [(1, Rect::new(0.0, 0.0, 100.0, 50.0), false), (2, Rect::new(0.0, 51.0, 100.0, 49.0), false)];
        let to = [(1, Rect::new(0.0, 0.0, 100.0, 100.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &|_| Fit::End, None);
        assert_eq!(j[0].clip, Some(Rect::new(0.0, 75.5, 100.0, 24.5)));
    }

    #[test]
    fn folding_crossfades_content_and_strip() {
        let from = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let to = [(1, r(0.0, 8.0), true), (2, r(9.0, 191.0), false)];
        let j = jobs(&from, &to, &[], 0.25, &|_| Fit::End, None);
        let one: Vec<_> = j.iter().filter(|j| j.id == 1).collect();
        assert_eq!(one.len(), 2);
        // El contenido conserva el tamaño del programa (plegado no cambia) y se va apagando.
        let content = one.iter().find(|j| !j.folded).unwrap();
        assert_eq!(content.rect.w, 100.0);
        assert!((content.alpha - 0.421_875).abs() < 1e-6, "antes que la tira: {}", content.alpha);
        // La tira tiene la caja de ahora (de 100 a 8: 77 de ancho) y se va encendiendo.
        let strip = one.iter().find(|j| j.folded).unwrap();
        assert_eq!(strip.rect.w, 77.0);
        assert_eq!(strip.clip, Some(strip.rect));
        assert_eq!(strip.alpha, 0.25);
    }

    #[test]
    fn a_folding_card_shrinks_into_its_strip() {
        let card = Some(Inset { head: 10.0, line: 1.0 });
        // Tarjeta con el contenido en (1, 10, 98, 89): su marco es (0, 0, 100, 100).
        let from = [(1, Rect::new(1.0, 10.0, 98.0, 89.0), false), (2, Rect::new(102.0, 10.0, 97.0, 89.0), false)];
        let to = [(1, r(0.0, 8.0), true), (2, Rect::new(10.0, 10.0, 189.0, 89.0), false)];
        let start = jobs(&from, &to, &[], 0.0, &|_| Fit::End, card);
        let strip = start.iter().find(|j| j.id == 1 && j.folded).unwrap();
        assert_eq!(strip.rect, r(0.0, 100.0), "sale del marco de la tarjeta, no del contenido");
        let end = jobs(&from, &to, &[], 0.999, &|_| Fit::End, card);
        let strip = end.iter().find(|j| j.id == 1 && j.folded).unwrap();
        assert!((strip.rect.w - 8.0).abs() < 0.2, "{:?}", strip.rect);
        let (content, clip) = end.iter().find(|j| j.id == 1 && !j.folded).map(|j| (j, j.clip.unwrap())).unwrap();
        assert_eq!((clip.x, clip.y), (strip.rect.x + 1.0, strip.rect.y + 10.0), "el contenido, dentro del marco");
        assert!((clip.w - (strip.rect.w - 2.0)).abs() < 1e-4);
        assert_eq!(content.rect.w, 98.0, "con el tamaño del programa");
    }

    #[test]
    fn unfolding_grows_the_strip_into_the_pane() {
        let from = [(1, r(0.0, 8.0), true), (2, r(9.0, 191.0), false)];
        let to = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &|_| Fit::End, None);
        let strip = j.iter().find(|j| j.id == 1 && j.folded).unwrap();
        assert_eq!(strip.rect.w, 54.0);
        assert_eq!(strip.alpha, 0.5);
        let content = j.iter().find(|j| j.id == 1 && !j.folded).unwrap();
        assert_eq!(content.rect.w, 100.0);
    }

    #[test]
    fn new_panes_fade_in_but_other_tabs_do_not() {
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(0.0, 100.0), false), (2, r(101.0, 99.0), false)];
        let j = jobs(&from, &to, &[], 0.4, &|_| Fit::End, None);
        let new = j.iter().find(|j| j.id == 2).unwrap();
        assert_eq!(new.alpha, 0.8);
        // Nace en el borde derecho del que le cede el sitio (200) y va hacia su caja (101).
        let clip = new.clip.unwrap();
        assert!((clip.x - 160.4).abs() < 1e-3 && (clip.w - 39.6).abs() < 1e-3, "{clip:?}");
        assert!((new.rect.x - 160.4).abs() < 1e-3 && new.rect.w == 99.0, "{:?}", new.rect);
        let other_tab = [(7, r(0.0, 200.0), false)];
        let j = jobs(&other_tab, &to, &[], 0.4, &|_| Fit::End, None);
        assert!(j.iter().all(|j| j.alpha == 1.0 && j.clip.is_none()));
    }

    #[test]
    fn a_float_shrinks_into_its_pill_and_grows_back_out() {
        let card = Some(Inset { head: 10.0, line: 1.0 });
        let float = Rect::new(101.0, 60.0, 80.0, 30.0);
        let pill = Rect::new(121.0, 90.0, 60.0, 0.0);
        let tiled = (1, Rect::new(1.0, 10.0, 198.0, 89.0), false);
        // A píldora: ya no está en `to`, pero no se cierra; va hacia la píldora y se apaga.
        let j = jobs(&[tiled, (2, float, false)], &[tiled], &[(2, pill)], 0.5, &|_| Fit::End, card);
        let two = j.iter().find(|j| j.id == 2).unwrap();
        assert_eq!(two.clip, Some(Rect::new(111.0, 75.0, 70.0, 15.0)));
        assert_eq!(two.rect.w, 80.0);
        assert_eq!(two.alpha, 0.25);
        // Una que ya estaba en píldora no se dibuja como panel.
        let j = jobs(&[tiled, (2, pill, false)], &[tiled], &[(2, pill)], 0.5, &|_| Fit::End, card);
        assert!(j.iter().all(|j| j.id != 2));
        // Al abrirla, crece desde ella.
        let j = jobs(&[tiled, (2, pill, false)], &[tiled, (2, float, false)], &[], 0.5, &|_| Fit::End, card);
        let two = j.iter().find(|j| j.id == 2).unwrap();
        assert_eq!(two.clip, Some(Rect::new(111.0, 75.0, 70.0, 15.0)));
        assert_eq!(two.alpha, 1.0);
    }

    #[test]
    fn web_pages_keep_the_larger_size_while_moving() {
        // Maquetándose ya al final, encogiendo, la página sigue con el tamaño de antes,
        // recortada a lo que se ve.
        let larger = |id| if id == 1 { Fit::Larger } else { Fit::End };
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(50.0, 100.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &larger, None);
        assert_eq!(j[0].rect, Rect::new(25.0, 0.0, 200.0, 100.0));
        assert_eq!(j[0].clip, Some(Rect::new(25.0, 0.0, 150.0, 100.0)));
        // Creciendo, ya con el de después; al acabar, el suyo.
        let j = jobs(&to, &from, &[], 0.5, &larger, None);
        assert_eq!(j[0].rect.w, 200.0);
        let j = jobs(&to, &from, &[], 1.0, &larger, None);
        assert_eq!(j[0].rect, r(0.0, 200.0));
        assert_eq!(j[0].clip, None);
    }

    #[test]
    fn pages_without_a_color_follow_the_pane_while_shrinking() {
        // Sin color de fondo, encogiendo, la página tiene en cada momento el tamaño que se ve.
        let live = |id| if id == 1 { Fit::Live } else { Fit::End };
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(50.0, 100.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &live, None);
        assert_eq!(j[0].rect, Rect::new(25.0, 0.0, 150.0, 100.0));
        // Creciendo, ya con el final (no deja hueco a la derecha).
        let j = jobs(&to, &from, &[], 0.5, &live, None);
        assert_eq!(j[0].rect.w, 200.0);
    }
}
