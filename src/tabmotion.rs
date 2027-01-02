//! Space bar motion. Each tab is tracked by its identity (`TabInfo::key`), not its position, and
//! is drawn with animated width and presence:
//!
//! - A new tab (⌘T) spawns at zero width in its slot and grows as it appears; tabs to its right
//!   and the `+` button shift out of the way automatically because each starts where the previous
//!   one ends.
//! - A closing tab shrinks until it disappears in place, and the remaining tabs close the gap.
//! - If a tab's width changes (different title, different agent), it transitions smoothly without
//!   jumping.
//! - The active highlight glides from the previous tab to the new one, and text and icons fade
//!   between inactive and active alongside it.
//! - Under the pointer, the background and close button fade in smoothly.
//! - While dragging, neighbors open a gap without changing the actual order until release.
//!
//! Hit testing uses the final layout (`TabBar`): during a transition, what is under the pointer
//! on release does not shift.

use std::time::{Duration, Instant};

use crate::anim::{self, Tween};
use crate::draw::{TabBar, TabInfo};
use crate::layout::Rect;

/// Duration for a closed tab to leave (shrink and fade out).
const LEAVE: Duration = Duration::from_millis(220);
/// Duration for text and icons to fade in/out when switching the active tab.
const ACTIVATE: Duration = Duration::from_millis(200);

/// A tab as drawn on this frame.
pub struct ShownTab {
    /// Its index in the current list (`None` if it is leaving).
    pub index: Option<usize>,
    pub info: TabInfo,
    /// The pill, with this frame's width.
    pub pill: Rect,
    /// Presence amount (0: not yet arrived or already gone).
    pub alpha: f32,
    /// Hover and active amounts (0 to 1).
    pub hover: f32,
    pub active: f32,
}

pub struct Shown {
    pub tabs: Vec<ShownTab>,
    /// The active highlight, at its position on this frame.
    pub highlight: Option<Rect>,
    /// The `+` button for a new space, after the last tab.
    pub new_space: Rect,
    /// The active tab renders above its neighbors until it settles into place.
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
    /// Uses unanimated geometry so shifting a neighbor does not change the drop target.
    /// The leading edge must cross the neighbor's center, regardless of width.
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

/// The highlight gliding toward tab `key` from `from`.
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
    /// Where the highlight was drawn on the last frame: the starting point if active changes.
    last_highlight: Option<Rect>,
    /// Strip start and end: if it changes (window resize, sidebar toggle), everything snaps into
    /// place without animating, since the window itself is moving.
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

    /// Updates tabs from `tabs` (and their final layout `bar`) and returns where each is drawn
    /// on this frame. `hovered`: index of the tab under the pointer.
    /// `still`: no animations (reduce motion, or window is not visible).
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

        // Current tabs in order; leaving tabs after whichever tab preceded them.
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
            // New tab: starts at zero width and presence, then animates to its slot.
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

        // Each tab starts where the previous one ends.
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

        // The highlight follows the active tab; when the active tab changes, it glides from where it was.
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

    /// Something is still moving: another frame is needed.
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

    /// A bar with 100-wide tabs and a 4 gap between them, starting at x = 10.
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

        // If the active tab changes before release, do not move the one taking its slot.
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
        // The first tab ends at 110 and its center is at 60.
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
        // Newly created: still zero width, not drawn; the `+` stays where it was.
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.new_space.x, 114.0);
        let mid = m.update(&bar(2), &two, None, false, t1 + Duration::from_millis(60));
        let new = mid.tabs.iter().find(|t| t.info.key == 2).unwrap();
        assert!(new.pill.w > 0.0 && new.pill.w < 100.0, "{:?}", new.pill);
        assert_eq!(new.pill.x, 114.0);
        assert!(new.alpha > 0.0 && new.alpha < 1.0);
        assert!(mid.new_space.x > 114.0 && mid.new_space.x < 218.0);
        // The highlight moves from the first tab toward the new one.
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
