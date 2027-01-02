//! Quick Look thumbnails (a video frame, an image, the first page of a PDF…)
//! and file kind descriptions as named by macOS ("PNG Image", "MPEG-4 Movie").
//!
//! Direct calls to QuickLook, CoreGraphics, and LaunchServices (`ffi::quicklook`).
//! These can be slow (Quick Look decodes the file), so call them from a background thread.

use std::path::Path;

/// Premultiplied RGBA bitmap, top row first.
pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use core_foundation::string::CFString;
    use core_foundation::url::CFURL;

    use super::Thumb;

    fn url(path: &Path) -> Option<CFURL> {
        CFURL::from_path(path, path.is_dir())
    }

    /// `icon`: Finder icon instead of file contents (apps, .zip…).
    pub fn thumbnail(path: &Path, max_w: u32, max_h: u32, icon: bool) -> Option<Thumb> {
        let (w, h, rgba) = ffi::quicklook::thumbnail(&url(path)?, max_w, max_h, icon)?;
        Some(Thumb { w, h, rgba })
    }

    /// The .icns of a bundle (.app, .prefPane…) from its Info.plist.
    pub fn bundle_icon(path: &Path) -> Option<std::path::PathBuf> {
        use core_foundation::bundle::CFBundle;
        let bundle = CFBundle::new(url(path)?)?;
        let info = bundle.info_dictionary();
        let key = CFString::from_static_string("CFBundleIconFile");
        let name = info.find(&key)?.downcast::<CFString>()?.to_string();
        let mut comps = Path::new(&name).components();
        if !matches!((comps.next(), comps.next()), (Some(std::path::Component::Normal(_)), None)) {
            return None;
        }
        let res = path.join("Contents/Resources");
        [res.join(&name), res.join(format!("{name}.icns"))].into_iter().find(|p| p.is_file())
    }

    pub fn kind(path: &Path) -> Option<String> {
        ffi::quicklook::kind(&url(path)?)
    }
}

/// Thumbnail fitting within `max_w`×`max_h` pixels, or None if Quick Look cannot render it.
pub fn thumbnail(path: &Path, max_w: u32, max_h: u32) -> Option<Thumb> {
    #[cfg(target_os = "macos")]
    {
        mac::thumbnail(path, max_w, max_h, false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_w, max_h);
        None
    }
}

/// File icon as rendered by Finder (app icon, .zip icon…).
pub fn icon(path: &Path, max: u32) -> Option<Thumb> {
    #[cfg(target_os = "macos")]
    {
        // Quick Look does not render bundles: their icon comes from the .icns they declare.
        let file = if path.is_dir() { mac::bundle_icon(path)? } else { path.to_path_buf() };
        mac::thumbnail(&file, max, max, true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max);
        None
    }
}

/// File kind in the system language ("PNG Image", "Folder"…).
pub fn kind(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        mac::kind(path).filter(|k| !k.is_empty())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_and_kind() {
        let png = Path::new("/System/Library/CoreServices/Finder.app/Contents/Resources/Finder.icns");
        let t = thumbnail(png, 64, 64).expect("miniatura del .icns");
        assert!(t.w > 0 && t.w <= 64 && t.h <= 64);
        let t = icon(Path::new("/System/Library/CoreServices/Finder.app"), 64).expect("icono");
        assert!(t.w > 0 && t.h > 0 && t.w <= 64 && t.h <= 64, "{}×{}", t.w, t.h);
        assert_eq!(t.rgba.len(), (t.w * t.h * 4) as usize);
        assert!(t.rgba.chunks(4).any(|p| p[3] > 0), "vacía");
        assert!(kind(Path::new("/System/Library/CoreServices/Finder.app")).is_some());
        assert!(thumbnail(Path::new("/no/existe"), 64, 64).is_none());
    }
}
