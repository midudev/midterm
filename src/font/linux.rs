//! Linux: la fuente de la interfaz es la sans-serif del escritorio (la que dé fontconfig: Ubuntu,
//! Cantarell, Noto Sans, DejaVu Sans…), rasterizada con crossfont igual que las del terminal. Las
//! que viajan con la app se añaden a las de fontconfig para este proceso.

use std::path::PathBuf;
use std::sync::{Once, OnceLock};
use std::time::Duration;

use crossfont::Size;

pub const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "DejaVu Sans Mono", "monospace"];

/// FreeType convierte puntos a píxeles a 96 ppp: se le dan píxeles.
pub fn size(px: f32) -> Size {
    Size::from_px(px)
}

/// `/usr/share/midterm/fonts` (o junto al ejecutable, `../share/midterm/fonts`) o, al ejecutar
/// con `cargo run`, `assets/fonts`.
fn fonts_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let installed = exe.parent()?.parent()?.join("share/midterm/fonts");
    let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
    [installed, dev].into_iter().find(|d| d.is_dir())
}

pub fn register_bundled() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(dir) = fonts_dir() {
            ffi::font::add_dir(&dir);
        }
    });
}

/// Familias monoespaciadas instaladas (las de `fc-list`) y la incluida, en orden alfabético. Sin
/// `fc-list`, las de por defecto.
pub fn monospace_families() -> Vec<String> {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            // La primera vez tras instalar fuentes rehace su caché: puede tardar unos segundos.
            let mut cmd = std::process::Command::new("fc-list");
            let out = platform::output_within(cmd.args([":spacing=mono", "family"]), Duration::from_secs(10));
            let mut fams = out.map_or_else(Vec::new, |o| parse_families(&String::from_utf8_lossy(&o)));
            if !fams.iter().any(|f| f == "Hack") && fonts_dir().is_some() {
                fams.push("Hack".into());
            }
            if fams.is_empty() {
                fams = DEFAULT_FAMILIES.iter().map(|s| s.to_string()).collect();
            }
            crate::sort::by_cached_key(&mut fams, |f| f.to_lowercase());
            fams.dedup();
            fams
        })
        .clone()
}

/// Una familia por línea; con varios nombres (`DejaVu Sans Mono,DejaVu Sans Mono Book`), el primero.
fn parse_families(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.split(',').next()).map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect()
}

/// Antes de abrir la ventana no se sabe la escala (en Wayland la da el compositor al abrirla):
/// las fuentes se cargan con la ventana ya abierta.
pub fn main_display_scale() -> Option<f32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fc_list() {
        let out = "DejaVu Sans Mono\nNoto Mono,Noto Mono Regular\n\n";
        assert_eq!(parse_families(out), ["DejaVu Sans Mono", "Noto Mono"]);
    }
}
