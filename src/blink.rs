//! Parpadeo suave del cursor: su opacidad según el tiempo desde la última actividad.
//!
//! Cada ciclo: visible, se desvanece, oculto y vuelve a aparecer, con una curva suave en los
//! fundidos. Solo hay frames durante los fundidos (a ~60 fps); en los tramos fijos se espera
//! al siguiente cambio. Tras `STOP_AFTER_MS` sin actividad se queda fijo y visible, así que en
//! reposo no se despierta nada.

/// Duración de un ciclo completo.
pub const PERIOD_MS: u64 = 1200;
/// Tiempo visible del todo al empezar el ciclo (y tras escribir o moverse el cursor).
const SHOW_MS: u64 = 500;
/// Duración de cada fundido (de salida y de entrada).
const FADE_MS: u64 = 200;
/// Tiempo oculto del todo.
const HIDE_MS: u64 = PERIOD_MS - SHOW_MS - 2 * FADE_MS;
/// Paso entre frames durante un fundido.
const FRAME_MS: u64 = 16;
/// Deja de parpadear tras este tiempo sin actividad. Es un número entero de ciclos, así que
/// acaba justo al terminar un fundido de entrada: visible y sin salto.
pub const STOP_AFTER_MS: u64 = PERIOD_MS * 25;

const FADE_OUT: u64 = SHOW_MS;
const HIDDEN: u64 = FADE_OUT + FADE_MS;
const FADE_IN: u64 = HIDDEN + HIDE_MS;

/// Curva suave (ease-in-out) entre 0 y 1.
fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Opacidad del cursor (1 = visible) `ms` milisegundos después de la última actividad.
/// Dentro de los fundidos va por pasos de `FRAME_MS`, para que solo cambie cuando toca frame.
pub fn opacity(ms: u64) -> f32 {
    if ms >= STOP_AFTER_MS {
        return 1.0;
    }
    let t = ms % PERIOD_MS;
    let step = |start: u64| ((t - start) / FRAME_MS * FRAME_MS) as f32 / FADE_MS as f32;
    match t {
        t if t < FADE_OUT => 1.0,
        t if t < HIDDEN => 1.0 - ease(step(FADE_OUT)),
        t if t < FADE_IN => 0.0,
        _ => ease(step(FADE_IN)),
    }
}

/// Cuándo (en ms desde la última actividad) cambia la opacidad, o `None` si ya no parpadea.
pub fn next_change(ms: u64) -> Option<u64> {
    if ms >= STOP_AFTER_MS {
        return None;
    }
    let t = ms % PERIOD_MS;
    let next_frame = |start: u64, end: u64| (start + ((t - start) / FRAME_MS + 1) * FRAME_MS).min(end);
    let next = match t {
        t if t < FADE_OUT => FADE_OUT,
        t if t < HIDDEN => next_frame(FADE_OUT, HIDDEN),
        t if t < FADE_IN => FADE_IN,
        _ => next_frame(FADE_IN, PERIOD_MS),
    };
    Some(ms - t + next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciclo() {
        assert_eq!(opacity(0), 1.0);
        assert_eq!(opacity(FADE_OUT - 1), 1.0);
        assert_eq!(opacity(FADE_OUT), 1.0);
        let mid = opacity(FADE_OUT + FADE_MS / 2);
        assert!(mid > 0.2 && mid < 0.8, "{mid}");
        assert_eq!(opacity(HIDDEN), 0.0);
        assert_eq!(opacity(FADE_IN - 1), 0.0);
        assert!(opacity(PERIOD_MS - 1) > 0.9);
        assert_eq!(opacity(PERIOD_MS), 1.0);
    }

    #[test]
    fn fundidos_monotonos() {
        let mut prev = 1.0;
        for ms in FADE_OUT..HIDDEN {
            let o = opacity(ms);
            assert!(o <= prev);
            prev = o;
        }
        let mut prev = 0.0;
        for ms in FADE_IN..PERIOD_MS {
            let o = opacity(ms);
            assert!(o >= prev);
            prev = o;
        }
    }

    #[test]
    fn solo_despierta_cuando_cambia() {
        // Entre un despertar y el siguiente la opacidad no cambia.
        let mut ms = 0;
        let mut wakes = 0;
        while let Some(next) = next_change(ms) {
            assert!(next > ms);
            let o = opacity(ms);
            assert!((ms..next).all(|m| opacity(m) == o), "cambia antes de {next} (desde {ms})");
            ms = next;
            wakes += 1;
        }
        assert_eq!(ms, STOP_AFTER_MS);
        assert_eq!(opacity(ms), 1.0);
        // Dos fundidos de ~13 frames y dos tramos fijos por ciclo.
        assert!(wakes < 30 * (STOP_AFTER_MS / PERIOD_MS) as usize, "{wakes}");
    }

    #[test]
    fn para_en_reposo() {
        assert_eq!(next_change(STOP_AFTER_MS), None);
        assert_eq!(opacity(STOP_AFTER_MS + 5_000), 1.0);
        // El último fundido de entrada acaba visible del todo.
        assert!(opacity(STOP_AFTER_MS - 1) > 0.9);
    }
}
