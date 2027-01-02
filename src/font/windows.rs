//! DirectWrite, via the same crossfont rasterizer that Alacritty uses on Windows.
use std::sync::OnceLock;

pub const DEFAULT_FAMILIES: &[&str] =
    &["Cascadia Mono", "Consolas", "Lucida Console", "Courier New", "Hack", "DejaVu Sans Mono", "Liberation Mono"];

pub fn size(px: f32) -> crossfont::Size {
    crossfont::Size::from_px(px)
}

// DirectWrite uses the user's font collection without installing fonts on the system.
pub fn register_bundled() {}

pub fn monospace_families() -> Vec<String> {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            let mut names = ffi::win32::monospace_families();
            if names.is_empty() {
                names.extend(DEFAULT_FAMILIES.iter().map(|s| s.to_string()));
            }
            crate::sort::by_cached_key(&mut names, |f| f.to_lowercase());
            names.dedup();
            names
        })
        .clone()
}

pub fn main_display_scale() -> Option<f32> {
    // winit provides the scale of the monitor on which each window is created.
    None
}
