//! macOS: an `NSOpenPanel` attached to the window. Appears immediately (`osascript` took over
//! 2 s to appear) and does not block the event loop.

use std::path::{Path, PathBuf};

use winit::window::Window;

/// Pick files (multiple) or a folder, starting in `dir`. `done` is called on the main thread.
pub fn pick(window: Option<&Window>, folder: bool, dir: Option<&Path>, done: impl Fn(Vec<PathBuf>) + Send + 'static) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK};
    use objc2_foundation::{NSString, NSURL};

    // Events (and the dialog response) arrive on the main thread.
    let Some(mtm) = MainThreadMarker::new() else { return };
    let ns_window = window.and_then(ffi::appkit::view).and_then(|v| v.window());
    // If macOS cannot display the dialog, do nothing (previously crashed the app).
    let Some(panel) = ffi::appkit::open_panel(mtm) else { return };
    panel.setCanChooseFiles(!folder);
    panel.setCanChooseDirectories(folder);
    panel.setAllowsMultipleSelection(!folder);
    panel.setCanCreateDirectories(folder);
    if let Some(dir) = dir.and_then(Path::to_str) {
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dir), true)));
    }
    let p = panel.clone();
    let block = RcBlock::new(move |response: NSModalResponse| {
        // Cancelling does nothing.
        if response != NSModalResponseOK {
            return;
        }
        let paths: Vec<PathBuf> =
            p.URLs().iter().filter_map(|u| u.path()).map(|s| PathBuf::from(s.to_string())).collect();
        if !paths.is_empty() {
            done(paths);
        }
    });
    match ns_window {
        Some(w) => panel.beginSheetModalForWindow_completionHandler(&w, &block),
        None => panel.beginWithCompletionHandler(&block),
    }
}
