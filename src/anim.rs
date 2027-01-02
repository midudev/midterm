//! Shared UI animation primitives: easing curves, durations, and a value that animates toward a
//! target (`Tween`) and can be retargeted mid-flight without jumping.
//!
//! Everything that moves or resizes uses the same curve (`ease_out`): fast start so it responds
//! on the same frame as the keypress, and gentle deceleration on arrival. Elements that fade in
//! or out with opacity only use a smoother curve on both ends (`ease_in_out`).

use std::time::{Duration, Instant};

/// Duration for elements that move or resize (panes, tabs, highlight).
pub const MOVE: Duration = Duration::from_millis(260);
/// Time for an element under the pointer to light up, and to fade out when leaving (slower).
pub const HOVER_IN: Duration = Duration::from_millis(90);
pub const HOVER_OUT: Duration = Duration::from_millis(180);
/// Time for an overlay to appear (command palette, preferences).
pub const OPEN: Duration = Duration::from_millis(160);
/// Vertical drop distance into place on open, in points.
pub const OPEN_DROP_PT: f32 = 8.0;
/// Maximum cadence between animation frames (120 Hz).
pub const FRAME: Duration = Duration::from_millis(8);

/// For inspecting steps during testing: `MIDTERM_ANIM_MS` sets the `MOVE` duration, scaling all
/// animations in slow motion by the same ratio.
pub fn slow() -> f32 {
    static K: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *K.get_or_init(|| {
        let ms = std::env::var("MIDTERM_ANIM_MS").ok().and_then(|v| v.parse::<f32>().ok());
        ms.map_or(1.0, |ms| ms / MOVE.as_millis() as f32)
    })
}

/// Disables all animations (`animations = false`): no motion or fades; everything jumps to its
/// final state on the same frame. Controlled by config via `set_enabled`.
static OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Applies the `animations` config setting on startup and whenever it changes.
pub fn set_enabled(on: bool) {
    OFF.store(!on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether animations are completely disabled: including fades, hover transitions, activity
/// indicators, scrolling titles, and cursor fade.
pub fn off() -> bool {
    OFF.load(std::sync::atomic::Ordering::Relaxed)
}

/// Accessibility "Reduce Motion": suppresses movement while still allowing opacity-only fades.
/// Polled at most once per second (checked every frame). Set `MIDTERM_REDUCE_MOTION=1` to test
/// without changing the system setting. Also returns `true` when animations are `off`.
pub fn reduced() -> bool {
    use std::cell::Cell;
    thread_local! {
        static SEEN: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
    }
    static FORCED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if off() || *FORCED.get_or_init(|| std::env::var_os("MIDTERM_REDUCE_MOTION").is_some_and(|v| v == "1")) {
        return true;
    }
    SEEN.with(|c| {
        let now = Instant::now();
        if let Some((_, v)) = c.get().filter(|(at, _)| now.duration_since(*at) < Duration::from_secs(1)) {
            return v;
        }
        let v = crate::os::reduce_motion();
        c.set(Some((now, v)));
        v
    })
}

/// Visibility progress for something opened at `opened` (0 to 1, eased). Immediately 1.0 when
/// Reduce Motion is active.
pub fn opening(opened: Instant, now: Instant) -> f32 {
    if reduced() {
        return 1.0;
    }
    ease_out(now.saturating_duration_since(opened).as_secs_f32() / (OPEN.as_secs_f32() * slow()))
}

/// Evaluates CSS `cubic-bezier(x1, y1, x2, y2)` at `x` (0 to 1).
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    let curve = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    // Solve for curve parameter `t` matching `x`: Newton's method, falling back to bisection.
    let mut t = x;
    for _ in 0..6 {
        let err = curve(x1, x2, t) - x;
        if err.abs() < 1e-5 {
            return curve(y1, y2, t);
        }
        let u = 1.0 - t;
        let d = 3.0 * u * u * x1 + 6.0 * u * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        t = (lo + hi) / 2.0;
        if curve(x1, x2, t) < x {
            lo = t;
        } else {
            hi = t;
        }
    }
    curve(y1, y2, t)
}

/// Fast start with gentle deceleration on arrival (CSS "ease out quint").
pub fn ease_out(x: f32) -> f32 {
    bezier(0.22, 1.0, 0.36, 1.0, x)
}

/// Smooth at both start and end: used for fades.
pub fn ease_in_out(x: f32) -> f32 {
    bezier(0.4, 0.0, 0.2, 1.0, x)
}

/// A value that animates from its current position to `to` over `dur` using `ease_out`.
/// Retargeting mid-flight continues from the current visual value so it never jumps.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    dur: Duration,
}

impl Tween {
    /// Stationary at `v`.
    pub fn at(v: f32, now: Instant) -> Tween {
        Tween { from: v, to: v, start: now, dur: Duration::ZERO }
    }

    pub fn value(&self, now: Instant) -> f32 {
        let k = self.progress(now);
        if k >= 1.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * ease_out(k)
    }

    fn progress(&self, now: Instant) -> f32 {
        // With animations off, immediately finish (including any tween that was mid-flight).
        if self.dur.is_zero() || off() {
            return 1.0;
        }
        now.saturating_duration_since(self.start).as_secs_f32() / (self.dur.as_secs_f32() * slow())
    }

    /// Target value.
    pub fn target(&self) -> f32 {
        self.to
    }

    /// Updates the target (if changed) and continues from the current visual value.
    pub fn set(&mut self, to: f32, now: Instant, dur: Duration) {
        if (to - self.to).abs() < 1e-3 {
            return;
        }
        *self = Tween { from: self.value(now), to, start: now, dur };
    }

    /// Jumps directly to `v` without animating.
    pub fn snap(&mut self, v: f32, now: Instant) {
        *self = Tween::at(v, now);
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.progress(now) < 1.0 && (self.to - self.from).abs() > 1e-3
    }
}

/// Tracks hover transitions by key `K`: the hovered item lights up over `HOVER_IN` and items
/// no longer hovered fade out over `HOVER_OUT` from their current value, so re-entering never
/// jumps.
pub struct Hover<K> {
    on: Option<(K, Tween)>,
    off: Vec<(K, Tween)>,
}

impl<K> Default for Hover<K> {
    fn default() -> Self {
        Hover { on: None, off: Vec::new() }
    }
}

impl<K: PartialEq + Copy> Hover<K> {
    /// Sets the item currently under the pointer.
    pub fn set(&mut self, k: Option<K>, now: Instant) {
        if self.on.as_ref().map(|(o, _)| *o) == k {
            return;
        }
        if let Some((old, tw)) = self.on.take() {
            let mut t = Tween::at(tw.value(now), now);
            t.set(0.0, now, HOVER_OUT);
            self.off.push((old, t));
        }
        if let Some(k) = k {
            let from = self.off.iter().position(|(o, _)| *o == k).map_or(0.0, |i| self.off.remove(i).1.value(now));
            let mut t = Tween::at(from, now);
            t.set(1.0, now, HOVER_IN);
            self.on = Some((k, t));
        }
        self.off.retain(|(_, t)| t.moving(now));
    }

    /// Current hover intensity for `k` (0 to 1).
    pub fn amount(&self, k: K, now: Instant) -> f32 {
        let on = self.on.iter().filter(|(o, _)| *o == k);
        on.chain(self.off.iter().filter(|(o, _)| *o == k)).map(|(_, t)| t.value(now)).next().unwrap_or(0.0)
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.on.iter().chain(&self.off).any(|(_, t)| t.moving(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_at_zero_and_end_at_one() {
        for f in [ease_out, ease_in_out] {
            assert_eq!(f(0.0), 0.0);
            assert_eq!(f(1.0), 1.0);
            let mut last = 0.0;
            for i in 1..100 {
                let v = f(i as f32 / 100.0);
                assert!(v >= last - 1e-4, "monótona");
                last = v;
            }
        }
        // Responds immediately: a quarter of the way through it has covered over half the distance.
        assert!(ease_out(0.25) > 0.6, "{}", ease_out(0.25));
        // The fade curve starts slowly.
        assert!(ease_in_out(0.1) < 0.1, "{}", ease_in_out(0.1));
    }

    #[test]
    fn retargeting_continues_from_where_it_is() {
        let t0 = Instant::now();
        let mut w = Tween::at(0.0, t0);
        w.set(100.0, t0, Duration::from_millis(200));
        let mid = t0 + Duration::from_millis(50);
        let seen = w.value(mid);
        assert!(seen > 0.0 && seen < 100.0);
        w.set(0.0, mid, Duration::from_millis(200));
        assert!((w.value(mid) - seen).abs() < 1e-3, "sin saltos");
        assert!(w.moving(mid));
        assert_eq!(w.value(mid + Duration::from_millis(200)), 0.0);
        assert!(!w.moving(mid + Duration::from_millis(200)));
        // Setting the same target does not restart the tween.
        let mut q = Tween::at(0.0, t0);
        q.set(10.0, t0, Duration::from_millis(100));
        q.set(10.0, t0 + Duration::from_millis(90), Duration::from_millis(100));
        assert!(!q.moving(t0 + Duration::from_millis(100)));
    }

    #[test]
    fn hover_lights_up_and_fades_out_from_where_it_was() {
        let t0 = Instant::now();
        let mut h = Hover::default();
        h.set(Some(1), t0);
        assert_eq!(h.amount(1, t0), 0.0);
        let mid = t0 + HOVER_IN / 3;
        let lit = h.amount(1, mid);
        assert!(lit > 0.0 && lit < 1.0);
        h.set(Some(2), mid);
        assert!((h.amount(1, mid) - lit).abs() < 1e-3, "se apaga desde donde iba");
        assert!(h.moving(mid));
        // Returning to the first item resumes from its remaining level.
        let back = mid + HOVER_OUT / 4;
        let left = h.amount(1, back);
        h.set(Some(1), back);
        assert!((h.amount(1, back) - left).abs() < 1e-3);
        let later = back + HOVER_OUT;
        assert_eq!(h.amount(1, later), 1.0);
        assert_eq!(h.amount(2, later), 0.0);
        assert!(!h.moving(later));
    }
}
