//! How long the Mac has been idle (keyboard, mouse, trackpad), to avoid sending mobile alerts for
//! activity you are already watching on screen.

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

/// `kCGEventSourceStateCombinedSessionState`.
const COMBINED_SESSION: i32 = 0;
/// `kCGAnyInputEventType`.
const ANY_INPUT: u32 = u32::MAX;

/// Seconds since the last keyboard or mouse input in this session.
pub fn seconds() -> f64 {
    // SAFETY: C function taking no pointers; accepts any state and event type.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION, ANY_INPUT) };
    if s.is_finite() {
        s.max(0.0)
    } else {
        0.0
    }
}
