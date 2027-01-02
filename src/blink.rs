//! Smooth cursor blinking: its opacity as a function of time since the last activity.
//!
//! Each cycle: visible, fades out, hidden, and fades back in, with a smooth curve on the fades.
//! Animated by Core Animation on a separate layer (see `renderer::Overlay`), so no frames are
//! needed while blinking: after `SHOW_MS` of inactivity a single frame hands off the cursor and
//! nothing repaints until something changes. After `CYCLES` cycles it stays steady and visible.

/// Duration of a full cycle.
pub const PERIOD_MS: u64 = 1200;
/// Time fully visible at the start of the cycle (and after typing or moving the cursor). Until
/// then the cursor stays in the frame, so typing behaves identically to a steady cursor.
pub const SHOW_MS: u64 = 500;
/// Duration of each fade (fade-out and fade-in).
const FADE_MS: u64 = 200;
/// Time fully hidden.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const HIDE_MS: u64 = PERIOD_MS - SHOW_MS - 2 * FADE_MS;
/// Cycles before staying steady (about 30 s without activity).
pub const CYCLES: u64 = 25;

/// Opacity at each point in the cycle (ms since cycle start). Between two different values
/// comes the smooth curve; between two equal ones, none.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const KEYFRAMES: [(u64, f32); 5] =
    [(0, 1.0), (SHOW_MS, 1.0), (SHOW_MS + FADE_MS, 0.0), (SHOW_MS + FADE_MS + HIDE_MS, 0.0), (PERIOD_MS, 1.0)];

/// Without animations (`anim::off`), the same cycle without fades: snaps off and on halfway
/// through each fade. Each value lasts until the next timestamp (the last one until the end).
pub const STEPS: [(u64, f32); 3] = [(0, 1.0), (SHOW_MS + FADE_MS / 2, 0.0), (PERIOD_MS - FADE_MS / 2, 1.0)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciclo() {
        assert_eq!(KEYFRAMES.first(), Some(&(0, 1.0)));
        assert_eq!(KEYFRAMES.last(), Some(&(PERIOD_MS, 1.0)));
        assert!(KEYFRAMES.windows(2).all(|w| w[0].0 < w[1].0));
        // Visible at the start: until `SHOW_MS`, the cursor can stay in the frame.
        assert_eq!(KEYFRAMES[1], (SHOW_MS, 1.0));
        // Without fades, equally visible at the start and turned off halfway through each fade.
        assert!(STEPS.windows(2).all(|w| w[0].0 < w[1].0 && w[1].0 < PERIOD_MS));
        assert!(STEPS[1].0 > SHOW_MS && STEPS[1].1 == 0.0);
    }
}
