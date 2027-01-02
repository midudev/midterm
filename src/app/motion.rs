//! Tab layout transitions: when splitting, closing, zooming, folding, or opening a pane, each
//! pane animates from its previous rect to its new one instead of snapping. Dragging a divider
//! or resizing the window is not animated (it tracks the pointer directly).
//!
//! The program already runs at its new size from the first frame: what moves is the viewport box
//! it is shown in, with content anchored top-left and clipped to that box (`Frame::set_clip`).
//! A folding pane crossfades with its strip, and a newly appearing pane fades in.
//! With "Reduce motion" enabled in Accessibility, nothing animates.

use super::*;

/// Duration of a transition (`anim::MOVE`; slowed down with `MIDTERM_ANIM_MS`).
fn duration() -> Duration {
    crate::anim::MOVE.mul_f32(crate::anim::slow())
}
use crate::anim::{ease_out, FRAME};

/// Horizontal shift when switching spaces, in points: just enough to convey direction.
const SPACE_SHIFT_PT: f32 = 36.0;
/// When switching spaces, the outgoing space leaves in the first stretch (up to `SPACE_OUT` of
/// the duration) and the incoming one enters starting at `SPACE_IN`: they only overlap while both
/// are nearly faded out. Crossfading simultaneously made two terminals legible on top of each other.
const SPACE_OUT: f32 = 0.4;
const SPACE_IN: f32 = 0.25;

/// Switching spaces: the outgoing one slides out and fades away while the incoming one slides in
/// from the opposite side and fades in (`SpaceAnim::shift`).
pub(super) struct SpaceAnim {
    /// How the outgoing space's panes looked, plus its cards and floats.
    from: Vec<PaneJob>,
    pub(super) cards: Vec<floatglue::FloatGeom>,
    pub(super) floats: Vec<floatglue::FloatGeom>,
    /// 1: the new space is to the right on the bar (enters from the right); -1: to the left.
    dir: f32,
    /// Stage where moving content is visible (below the tab bar and right of the sidebar):
    /// nothing spills outside it.
    pub(super) stage: Rect,
    start: Instant,
}

impl SpaceAnim {
    /// Raw progress (0 to 1, un-eased).
    fn progress(&self) -> f32 {
        self.start.elapsed().as_secs_f32() / duration().as_secs_f32()
    }

    /// Shifts and fades `to` (the new space's panes) and prepends the outgoing space's still-live
    /// panes (`exists`) so they draw underneath. Panes present in both (pinned across all spaces)
    /// stay put; panes matching `fixed` (web pages: AppKit views drawn on top of everything that
    /// would escape the stage) only fade. Returns how many outgoing panes were prepended.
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

    /// Was `id` visible in the outgoing space?
    pub(super) fn left(&self, id: usize) -> bool {
        self.from.iter().any(|j| j.id == id)
    }

    /// Cards and floats of the outgoing space, so their frames can still be drawn.
    pub(super) fn left_behind(&self) -> impl Iterator<Item = &floatglue::FloatGeom> {
        self.cards.iter().chain(&self.floats)
    }
}

/// A recently closed pane while it animates away (see `jobs` and `SpaceAnim`): its terminal, if
/// any (the process has already been closed when detached), its card, and its header label.
pub(super) struct Dying {
    pub(super) id: usize,
    pub(super) pane: Option<Pane>,
    /// Its home screen, if any: animates away with it (rather than revealing the terminal below).
    pub(super) home: Option<crate::home::Home>,
    /// Its web page, if it was a browser pane (`web_closed`): the view follows the closing card.
    pub(super) web: Option<crate::webpane::WebPane>,
    pub(super) card: Option<floatglue::FloatGeom>,
    pub(super) label: (String, Option<crate::agents::Agent>, crate::icons::Icon),
}

pub(super) struct LayoutAnim {
    /// How each pane looked at the start: its rect and whether it was folded.
    from: Vec<(usize, Rect, bool)>,
    /// Panes that were floating at the start: when returning to the grid, they stay above other
    /// cards until they settle (`lifted`).
    floated: Vec<usize>,
    start: Instant,
}

/// Opening or closing the sidebar: its edge and the tab bar start animate from their old
/// positions to their new ones using the same curve as the panes (`animate_layout`).
pub(super) struct SideAnim {
    from_w: f32,
    from_inset: f32,
    start: Instant,
}

/// A pane as drawn in this frame. While folding or unfolding there are two entries: the content
/// and the strip, each with its own alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PaneJob {
    pub(super) id: usize,
    /// Where it is drawn: size is the program's size, and origin is the current box's top-left.
    pub(super) rect: Rect,
    pub(super) folded: bool,
    /// Current box to clip against (`None`: not animating).
    pub(super) clip: Option<Rect>,
    pub(super) alpha: f32,
}

/// Distance from a card frame (`floatglue::FloatGeom::card`) to its content: header on top and
/// border on the sides and bottom. Without cards (the home screen), `None`.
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

/// Where a newly created pane ending at `end` emerges from: a zero-thickness edge on the side of
/// the pane yielding space to it (the still-present pane that previously overlapped most of `end`).
/// `None` if it did not take space from any pane.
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
    // A folded strip only changes width: it grows out from its edge.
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

/// Where a closing pane that was at `start` collapses to: a zero-thickness edge on the far side of
/// the pane taking over its space (the inverse of `seed`). `None` if no pane takes its space.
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

/// Panes of `to` (with their final rect and folded flag) at eased progress `t` (0 to 1) of the
/// transition from `from`. Moving panes already use their final size and fill any uncovered box
/// area with their background color, unless overridden by `fit` (for web pages, see `Fit`).
/// `card`: inset from a card frame to its content (folded strips have none: their rect is the
/// frame). `pills`: floats collapsed to a pill, with the zero-height content rect of their frame.
/// How a pane is sized while moving (`jobs`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Fit {
    /// Final size right away: terminals, and web pages with a background color that cannot be
    /// laid out at a different size than the view (uncovered box area is filled with that color).
    End,
    /// Larger of start and end, clipped to what is visible: web pages already laid out at the
    /// final size inside that box (`WebView::fix_layout`), with excess filled by their color.
    Larger,
    /// Final size when growing; current visible size when shrinking (WebKit re-layouts each
    /// frame like Safari on window resize, so shrinking never leaves a gap). Used for pages
    /// without a solid background color (an image or gradient) where excess cannot be painted.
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
    // Closing panes go first so they draw underneath: they fold toward the edge of the pane
    // taking their space, keeping edges flush, and fade out; if no pane replaces them, just fade.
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
            // New pane (unless switching to another whole tab, which appears immediately): spawns
            // at the edge of the pane yielding space and grows as that pane shrinks, keeping edges
            // flush; if it takes space from nobody (a float), it simply fades in.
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
            // Folding or unfolding: the card shrinks into the strip (or grows out of it) and the
            // two crossfade within the same rect. Content (at the program's size: previous size
            // when folding, since folded panes do not resize) fades out earlier and in later so
            // it is never seen squished inside the strip.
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
    // Panes collapsing to a pill shrink down to it (their frame becomes the pill) while their
    // content fades out. Expanding is the reverse, handled like any moving pane via `from`.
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
    /// Before a layout change that should animate: snapshot current visuals (if a transition is
    /// already running, snapshot its in-flight state so we continue smoothly without jumping).
    pub(super) fn animate_layout(&mut self) {
        if self.occluded || self.gfx.is_none() || crate::anim::reduced() {
            self.layout_anim = None;
            return;
        }
        // For a pane crossfading with its strip, pick whichever is more visible.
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
        // The departing home screen had no card (it spans full width right below the bar):
        // start the terminal card filling that area with its header just below the bar (rather
        // than above it, overlapping the tab).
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

    /// After `relayout`: discard the pending transition if nothing actually moved.
    pub(super) fn settle_layout_anim(&mut self) {
        if !std::mem::take(&mut self.layout_anim_pending) {
            return;
        }
        let pills = self.pill_bodies();
        let Some(anim) = &mut self.layout_anim else { return };
        let to = self.layout.panes.iter().map(|(id, r)| (*id, *r, self.layout.folded.contains(id)));
        let changed = to.clone().any(|(id, r, f)| anim.from.iter().any(|&(i, fr, ff)| i == id && (fr != r || ff != f)));
        let added = to.clone().any(|(id, ..)| !anim.from.iter().any(|(i, ..)| *i == id));
        // A pane collapsing into a pill (or a pill changing position).
        let pilled = pills.into_iter().any(|(id, r)| anim.from.iter().any(|&(i, fr, _)| i == id && fr != r));
        // Switching to a whole other tab (even carrying a pinned float) skips the transition.
        let floating = |id: usize| self.layout.floats.iter().any(|g| g.id == id);
        let tiled = to.clone().any(|(id, ..)| !floating(id) && anim.from.iter().any(|(i, ..)| *i == id));
        if tiled && (changed || added || pilled) {
            anim.start = Instant::now();
        } else {
            self.layout_anim = None;
        }
    }

    /// Cards that stopped floating in this transition: render above other cards until they arrive
    /// at their grid slot, just like floats (otherwise lower cards' text would paint on top).
    pub(super) fn lifted(&self) -> Vec<usize> {
        let Some(anim) = &self.layout_anim else { return Vec::new() };
        anim.floated.iter().copied().filter(|id| self.layout.cards.iter().any(|g| g.id == *id)).collect()
    }

    /// Floating panes collapsed to a pill, with the content rect matching their frame (zero
    /// height, right below the header): they grow out of it when expanded and shrink into it when
    /// collapsed.
    fn pill_bodies(&self) -> Vec<(usize, Rect)> {
        let inset = self.card_inset();
        let floats = self.layout.floats.iter().filter(|g| g.pill);
        floats.map(|g| (g.id, inset.map_or(g.frame, |c| c.inner(g.frame)))).collect()
    }

    /// What to draw for each pane in this frame (see `PaneJob`).
    pub(super) fn pane_jobs(&self) -> Vec<PaneJob> {
        self.pane_jobs_split().0
    }

    /// Like `pane_jobs`, plus how many leading entries belong to the outgoing space (`SpaceAnim`).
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
        // Closing panes are placed first (`jobs`).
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

    /// Before switching to space `to`: snapshot the current space so it can animate out.
    pub(super) fn animate_space(&mut self, to: usize) {
        if to == self.active || self.occluded || self.gfx.is_none() || crate::anim::reduced() {
            self.space_anim = None;
            return;
        }
        // Only what is currently visible in this space (excluding remnants of the previous one).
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

    /// Before removing closing pane `id`, stash it so it can still be drawn while animating away.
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

    /// Release closed panes once they are no longer being drawn (reopenable ones stay alive a bit
    /// longer for undo: see `reopenglue`).
    pub(super) fn prune_dying(&mut self) {
        if self.layout_anim.is_none() && self.space_anim.is_none() {
            for d in std::mem::take(&mut self.dying) {
                self.closed.adopt(d.id, d.pane, d.home);
            }
        }
    }

    /// Open or close the sidebar via `change`, animating it (`SideAnim`).
    pub(super) fn animate_sidebar(&mut self, change: impl FnOnce(&mut App)) {
        let from = self.side_shown().map_or((self.sidebar_width(), self.space_bar_inset()), |(w, inset, _)| (w, inset));
        self.animate_layout();
        change(self);
        let still = self.occluded || self.gfx.is_none() || crate::anim::reduced();
        let moved = (self.sidebar_width() - from.0).abs() > 0.5;
        self.side_anim =
            (!still && moved).then(|| SideAnim { from_w: from.0, from_inset: from.1, start: Instant::now() });
    }

    /// While the sidebar is opening or closing: its visible width, where the tab bar starts, and
    /// its full open width.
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

    /// Schedule a single frame even if sidebar, panes, and space transition are all running at once.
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
        // Grows from 100 to 200: halfway through it is visible up to 150, with content already at 200.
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
        // Goes first (underneath) and its left edge tracks the growing pane's right edge (150).
        assert_eq!(j[0].id, 2);
        assert_eq!(j[0].clip, Some(r(150.5, 49.5)));
        assert_eq!(j[0].rect.w, 99.0, "el contenido con su tamaño");
        assert_eq!(j[0].alpha, 0.75);
        // Below another pane: folds downward.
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
        // Content keeps the program's size (folded panes do not resize) and fades out.
        let content = one.iter().find(|j| !j.folded).unwrap();
        assert_eq!(content.rect.w, 100.0);
        assert!((content.alpha - 0.421_875).abs() < 1e-6, "antes que la tira: {}", content.alpha);
        // The strip uses the current box (from 100 to 8: width 77) and fades in.
        let strip = one.iter().find(|j| j.folded).unwrap();
        assert_eq!(strip.rect.w, 77.0);
        assert_eq!(strip.clip, Some(strip.rect));
        assert_eq!(strip.alpha, 0.25);
    }

    #[test]
    fn a_folding_card_shrinks_into_its_strip() {
        let card = Some(Inset { head: 10.0, line: 1.0 });
        // Card with content at (1, 10, 98, 89): its outer frame is (0, 0, 100, 100).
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
        // Spawns at the right edge of the yielding pane (200) and moves to its box (101).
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
        // Collapsing to a pill: no longer in `to`, not closed; shrinks toward the pill and fades out.
        let j = jobs(&[tiled, (2, float, false)], &[tiled], &[(2, pill)], 0.5, &|_| Fit::End, card);
        let two = j.iter().find(|j| j.id == 2).unwrap();
        assert_eq!(two.clip, Some(Rect::new(111.0, 75.0, 70.0, 15.0)));
        assert_eq!(two.rect.w, 80.0);
        assert_eq!(two.alpha, 0.25);
        // One that was already a pill is not drawn as a pane.
        let j = jobs(&[tiled, (2, pill, false)], &[tiled], &[(2, pill)], 0.5, &|_| Fit::End, card);
        assert!(j.iter().all(|j| j.id != 2));
        // When expanded, grows back out from the pill.
        let j = jobs(&[tiled, (2, pill, false)], &[tiled, (2, float, false)], &[], 0.5, &|_| Fit::End, card);
        let two = j.iter().find(|j| j.id == 2).unwrap();
        assert_eq!(two.clip, Some(Rect::new(111.0, 75.0, 70.0, 15.0)));
        assert_eq!(two.alpha, 1.0);
    }

    #[test]
    fn web_pages_keep_the_larger_size_while_moving() {
        // Already laid out at the end size: while shrinking, the page keeps its previous size,
        // clipped to what is visible.
        let larger = |id| if id == 1 { Fit::Larger } else { Fit::End };
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(50.0, 100.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &larger, None);
        assert_eq!(j[0].rect, Rect::new(25.0, 0.0, 200.0, 100.0));
        assert_eq!(j[0].clip, Some(Rect::new(25.0, 0.0, 150.0, 100.0)));
        // While growing, already at the final size; when done, settled on its own rect.
        let j = jobs(&to, &from, &[], 0.5, &larger, None);
        assert_eq!(j[0].rect.w, 200.0);
        let j = jobs(&to, &from, &[], 1.0, &larger, None);
        assert_eq!(j[0].rect, r(0.0, 200.0));
        assert_eq!(j[0].clip, None);
    }

    #[test]
    fn pages_without_a_color_follow_the_pane_while_shrinking() {
        // Without a background color, while shrinking, the page matches the visible size each frame.
        let live = |id| if id == 1 { Fit::Live } else { Fit::End };
        let from = [(1, r(0.0, 200.0), false)];
        let to = [(1, r(50.0, 100.0), false)];
        let j = jobs(&from, &to, &[], 0.5, &live, None);
        assert_eq!(j[0].rect, Rect::new(25.0, 0.0, 150.0, 100.0));
        // While growing, already at the final size (leaves no gap on the right).
        let j = jobs(&to, &from, &[], 0.5, &live, None);
        assert_eq!(j[0].rect.w, 200.0);
    }
}
