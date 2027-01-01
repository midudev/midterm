//! Cuánto llevas sin tocar el Mac (teclado, ratón, trackpad), para no mandarte al móvil un
//! aviso de algo que estás viendo en la pantalla.

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

/// `kCGEventSourceStateCombinedSessionState`.
const COMBINED_SESSION: i32 = 0;
/// `kCGAnyInputEventType`.
const ANY_INPUT: u32 = u32::MAX;

/// Segundos desde la última vez que usaste el teclado o el ratón en esta sesión.
pub fn seconds() -> f64 {
    // SAFETY: función de C sin punteros; acepta cualquier estado y tipo de evento.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION, ANY_INPUT) };
    if s.is_finite() {
        s.max(0.0)
    } else {
        0.0
    }
}
