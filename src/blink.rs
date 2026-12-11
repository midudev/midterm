//! Parpadeo suave del cursor: su opacidad según el tiempo desde la última actividad.
//!
//! Cada ciclo: visible, se desvanece, oculto y vuelve a aparecer, con una curva suave en los
//! fundidos. Lo anima Core Animation sobre una capa aparte (ver `renderer::Overlay`), así que
//! no hace falta ningún frame mientras parpadea: tras `SHOW_MS` sin actividad se pinta uno que
//! le pasa el cursor y ya no se repinta hasta que algo cambie. Tras `CYCLES` ciclos se queda
//! fijo y visible.

/// Duración de un ciclo completo.
pub const PERIOD_MS: u64 = 1200;
/// Tiempo visible del todo al empezar el ciclo (y tras escribir o moverse el cursor). Hasta
/// entonces el cursor va en el frame: así teclear no cambia nada respecto a un cursor fijo.
pub const SHOW_MS: u64 = 500;
/// Duración de cada fundido (de salida y de entrada).
const FADE_MS: u64 = 200;
/// Tiempo oculto del todo.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const HIDE_MS: u64 = PERIOD_MS - SHOW_MS - 2 * FADE_MS;
/// Ciclos hasta quedarse fijo (unos 30 s sin actividad).
pub const CYCLES: u64 = 25;

/// Opacidad en cada punto del ciclo (ms desde que empieza). Entre dos valores distintos va la
/// curva suave; entre dos iguales, nada.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const KEYFRAMES: [(u64, f32); 5] =
    [(0, 1.0), (SHOW_MS, 1.0), (SHOW_MS + FADE_MS, 0.0), (SHOW_MS + FADE_MS + HIDE_MS, 0.0), (PERIOD_MS, 1.0)];

/// Sin animaciones (`anim::off`), el mismo ciclo sin fundidos: se apaga y se enciende de golpe a
/// mitad de cada uno. Cada valor dura hasta el instante siguiente (el último, hasta el final).
pub const STEPS: [(u64, f32); 3] = [(0, 1.0), (SHOW_MS + FADE_MS / 2, 0.0), (PERIOD_MS - FADE_MS / 2, 1.0)];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciclo() {
        assert_eq!(KEYFRAMES.first(), Some(&(0, 1.0)));
        assert_eq!(KEYFRAMES.last(), Some(&(PERIOD_MS, 1.0)));
        assert!(KEYFRAMES.windows(2).all(|w| w[0].0 < w[1].0));
        // Visible al empezar: hasta `SHOW_MS` el cursor puede seguir en el frame.
        assert_eq!(KEYFRAMES[1], (SHOW_MS, 1.0));
        // Sin fundidos, igual de visible al empezar y apagado a mitad de cada fundido.
        assert!(STEPS.windows(2).all(|w| w[0].0 < w[1].0 && w[1].0 < PERIOD_MS));
        assert!(STEPS[1].0 > SHOW_MS && STEPS[1].1 == 0.0);
    }
}
