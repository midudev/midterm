//! Linux: the UI font is the desktop sans-serif (whatever fontconfig provides: Ubuntu, Cantarell,
//! Noto Sans, DejaVu Sans…), rasterized with crossfont just like the terminal fonts. Fonts
//! bundled with the app are added to fontconfig for this process.

use std::path::PathBuf;
use std::sync::{Once, OnceLock};
use std::time::Duration;

use crossfont::Size;

pub const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "DejaVu Sans Mono", "monospace"];

/// FreeType converts points to pixels at 96 dpi: pass pixels directly.
pub fn size(px: f32) -> Size {
    Size::from_px(px)
}

/// `/usr/share/midterm/fonts` (or next to the executable, `../share/midterm/fonts`) or, when
/// running with `cargo run`, `assets/fonts`.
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

/// Installed monospace families (from `fc-list`) plus the bundled one, in alphabetical order.
/// Falls back to defaults without `fc-list`.
pub fn monospace_families() -> Vec<String> {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            // The first run after installing fonts rebuilds its cache: this may take a few seconds.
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

/// One family per line; for multiple names (`DejaVu Sans Mono,DejaVu Sans Mono Book`), take the first.
fn parse_families(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.split(',').next()).map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect()
}

/// The scale is unknown before opening the window (on Wayland the compositor provides it on open):
/// fonts are loaded once the window is open.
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
