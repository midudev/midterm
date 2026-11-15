//! Dibujo propio de caracteres de caja (U+2500–U+257F) y bloques (U+2580–U+259F),
//! para que encajen sin huecos aunque el interlineado sea mayor que el de la fuente.

use crate::config::Color;
use crate::renderer::Frame;

/// Brazos de cada carácter U+2500..=U+257F: arriba, derecha, abajo, izquierda.
/// 0 = nada, 1 = fino, 2 = grueso, 3 = doble, 4 = discontinuo fino, 5 = discontinuo grueso.
const BOX: [&str; 128] = [
    "0101", "0202", "1010", "2020", "0404", "0505", "4040", "5050", // 2500
    "0404", "0505", "4040", "5050", "0110", "0210", "0120", "0220", // 2508
    "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200", // 2510
    "1001", "1002", "2001", "2002", "1110", "1210", "2110", "1120", // 2518
    "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021", // 2520
    "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212", // 2528
    "0121", "0122", "0221", "0222", "1101", "1102", "1201", "1202", // 2530
    "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212", // 2538
    "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212", // 2540
    "1222", "2122", "2221", "2222", "0404", "0505", "4040", "5050", // 2548
    "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033", // 2550
    "1300", "3100", "3300", "1003", "3001", "3003", "1310", "3130", // 2558
    "3330", "1013", "3031", "3033", "0313", "0131", "0333", "1303", // 2560
    "3101", "3303", "1313", "3131", "3333", "R", "R", "R", // 2568 (256D..256F redondeadas)
    "R", "X", "X", "X", "0001", "1000", "0100", "0010", // 2570
    "0002", "2000", "0200", "0020", "0201", "1020", "0102", "2010", // 2578
];

pub fn is_special(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259f)
}

/// Dibuja `c` en la celda; devuelve false si no es un carácter que sepamos dibujar.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    frame: &mut Frame,
    layer: usize,
    c: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    light: f32,
) -> bool {
    let cp = c as u32;
    match cp {
        0x2500..=0x257f => draw_box(frame, layer, cp, x, y, w, h, color, light),
        0x2580..=0x259f => {
            draw_block(frame, layer, cp, x, y, w, h, color);
            true
        },
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_box(
    frame: &mut Frame,
    layer: usize,
    cp: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    light: f32,
) -> bool {
    let spec = BOX[(cp - 0x2500) as usize];
    let t1 = light.max(1.0).round();
    let t2 = (t1 * 2.0).max(2.0);
    let cx = x + (w / 2.0).floor();
    let cy = y + (h / 2.0).floor();

    if spec == "X" {
        return false; // diagonales: las dibuja la fuente
    }
    if spec == "R" {
        // Esquinas redondeadas ╭ ╮ ╯ ╰ (coordenadas de pantalla, y hacia abajo).
        let (sx, sy, a0) = match cp {
            0x256d => (1.0, 1.0, 180.0f32), // ╭ abajo + derecha
            0x256e => (-1.0, 1.0, 270.0),   // ╮ abajo + izquierda
            0x256f => (-1.0, -1.0, 0.0),    // ╯ arriba + izquierda
            _ => (1.0, -1.0, 90.0),         // ╰ arriba + derecha
        };
        let r = (w / 2.0).floor().min((h / 2.0).floor()).max(1.0);
        let ccx = cx + sx * r;
        let ccy = cy + sy * r;
        let ht = (t1 / 2.0).floor();
        let steps = (r * 3.0).max(8.0) as i32;
        for i in 0..=steps {
            let a = (a0 + 90.0 * i as f32 / steps as f32).to_radians();
            let px = (ccx + r * a.cos() - ht).round();
            let py = (ccy + r * a.sin() - ht).round();
            frame.rect(layer, px, py, t1, t1, color);
        }
        // Prolongaciones rectas hasta el borde de la celda.
        let vx = cx - ht;
        if sy > 0.0 {
            frame.rect(layer, vx, ccy, t1, y + h - ccy, color);
        } else {
            frame.rect(layer, vx, y, t1, ccy - y, color);
        }
        let hy = cy - ht;
        if sx > 0.0 {
            frame.rect(layer, ccx, hy, x + w - ccx, t1, color);
        } else {
            frame.rect(layer, x, hy, ccx - x, t1, color);
        }
        return true;
    }

    let arms: Vec<u8> = spec.bytes().map(|b| b - b'0').collect();
    let (up, right, down, left) = (arms[0], arms[1], arms[2], arms[3]);
    let thick = |k: u8| match k {
        1 | 4 => t1,
        2 | 5 => t2,
        3 => t1,
        _ => 0.0,
    };
    let d = (t1 * 1.5).ceil().max(2.0); // separación de las líneas dobles
    let tv = thick(up).max(thick(down));
    let th = thick(left).max(thick(right));
    let has_v = up != 0 || down != 0;
    let has_h = left != 0 || right != 0;
    let join_h = if up == 3 || down == 3 { d + t1 } else { (tv / 2.0).ceil() };
    let join_v = if left == 3 || right == 3 { d + t1 } else { (th / 2.0).ceil() };

    let dashed_h = |frame: &mut Frame, x0: f32, x1: f32, yy: f32, t: f32| {
        let seg = ((x1 - x0) / 2.0).max(2.0);
        let mut xx = x0;
        while xx < x1 {
            frame.rect(layer, xx.round(), yy, (seg * 0.6).max(1.0).round(), t, color);
            xx += seg;
        }
    };
    let dashed_v = |frame: &mut Frame, y0: f32, y1: f32, xx: f32, t: f32| {
        let seg = ((y1 - y0) / 2.0).max(2.0);
        let mut yy = y0;
        while yy < y1 {
            frame.rect(layer, xx, yy.round(), t, (seg * 0.6).max(1.0).round(), color);
            yy += seg;
        }
    };

    // Brazos horizontales
    for (k, is_right) in [(left, false), (right, true)] {
        match k {
            0 => {},
            3 => {
                let top_stop = if up != 0 {
                    if is_right {
                        cx + d
                    } else {
                        cx - d
                    }
                } else if is_right {
                    cx - d
                } else {
                    cx + d + t1
                };
                let bot_stop = if down != 0 {
                    if is_right {
                        cx + d
                    } else {
                        cx - d
                    }
                } else if is_right {
                    cx - d
                } else {
                    cx + d + t1
                };
                for (yy, stop) in [(cy - d, top_stop), (cy + d, bot_stop)] {
                    if is_right {
                        frame.rect(layer, stop, yy, x + w - stop, t1, color);
                    } else {
                        frame.rect(layer, x, yy, stop - x, t1, color);
                    }
                }
            },
            4 | 5 => {
                let t = thick(k);
                let yy = cy - (t / 2.0).floor();
                if is_right {
                    dashed_h(frame, cx, x + w, yy, t)
                } else {
                    dashed_h(frame, x, cx, yy, t)
                }
            },
            _ => {
                let t = thick(k);
                let yy = cy - (t / 2.0).floor();
                let ext = if has_v { join_h } else { 0.0 };
                if is_right {
                    frame.rect(layer, cx - ext, yy, x + w - cx + ext, t, color);
                } else {
                    frame.rect(layer, x, yy, cx - x + ext + if has_v { 0.0 } else { t }, t, color);
                }
            },
        }
    }
    // Brazos verticales
    for (k, is_down) in [(up, false), (down, true)] {
        match k {
            0 => {},
            3 => {
                let left_stop = if left != 0 {
                    if is_down {
                        cy + d
                    } else {
                        cy - d
                    }
                } else if is_down {
                    cy - d
                } else {
                    cy + d + t1
                };
                let right_stop = if right != 0 {
                    if is_down {
                        cy + d
                    } else {
                        cy - d
                    }
                } else if is_down {
                    cy - d
                } else {
                    cy + d + t1
                };
                for (xx, stop) in [(cx - d, left_stop), (cx + d, right_stop)] {
                    if is_down {
                        frame.rect(layer, xx, stop, t1, y + h - stop, color);
                    } else {
                        frame.rect(layer, xx, y, t1, stop - y, color);
                    }
                }
            },
            4 | 5 => {
                let t = thick(k);
                let xx = cx - (t / 2.0).floor();
                if is_down {
                    dashed_v(frame, cy, y + h, xx, t)
                } else {
                    dashed_v(frame, y, cy, xx, t)
                }
            },
            _ => {
                let t = thick(k);
                let xx = cx - (t / 2.0).floor();
                let ext = if has_h { join_v } else { 0.0 };
                if is_down {
                    frame.rect(layer, xx, cy - ext, t, y + h - cy + ext, color);
                } else {
                    frame.rect(layer, xx, y, t, cy - y + ext + if has_h { 0.0 } else { t }, color);
                }
            },
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn draw_block(frame: &mut Frame, layer: usize, cp: u32, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let fh = |n: f32| (h * n / 8.0).round();
    let fw = |n: f32| (w * n / 8.0).round();
    let (hw, hh) = ((w / 2.0).round(), (h / 2.0).round());
    let mut r = |rx: f32, ry: f32, rw: f32, rh: f32| frame.rect(layer, x + rx, y + ry, rw, rh, color);
    match cp {
        0x2580 => r(0.0, 0.0, w, hh),
        0x2581..=0x2588 => {
            let n = (cp - 0x2580) as f32;
            r(0.0, h - fh(n), w, fh(n));
        },
        0x2589..=0x258f => {
            let n = (0x2590 - cp) as f32;
            r(0.0, 0.0, fw(n), h);
        },
        0x2590 => r(w - hw, 0.0, hw, h),
        0x2591..=0x2593 => {
            let a = [0.25, 0.5, 0.75][(cp - 0x2591) as usize];
            frame.rect(layer, x, y, w, h, color.alpha(a));
        },
        0x2594 => r(0.0, 0.0, w, fh(1.0)),
        0x2595 => r(w - fw(1.0), 0.0, fw(1.0), h),
        _ => {
            // Cuadrantes: UL, UR, LL, LR
            let q: [bool; 4] = match cp {
                0x2596 => [false, false, true, false],
                0x2597 => [false, false, false, true],
                0x2598 => [true, false, false, false],
                0x2599 => [true, false, true, true],
                0x259a => [true, false, false, true],
                0x259b => [true, true, true, false],
                0x259c => [true, true, false, true],
                0x259d => [false, true, false, false],
                0x259e => [false, true, true, false],
                _ => [false, true, true, true],
            };
            if q[0] {
                r(0.0, 0.0, hw, hh);
            }
            if q[1] {
                r(hw, 0.0, w - hw, hh);
            }
            if q[2] {
                r(0.0, hh, hw, h - hh);
            }
            if q[3] {
                r(hw, hh, w - hw, h - hh);
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_complete() {
        assert_eq!(BOX.len(), 128);
        // ┌ = derecha + abajo finos
        assert_eq!(BOX[0x250c - 0x2500], "0110");
        // ╬ = cruce doble
        assert_eq!(BOX[0x256c - 0x2500], "3333");
        // ╿ = arriba grueso + abajo fino
        assert_eq!(BOX[0x257f - 0x2500], "2010");
    }
}
