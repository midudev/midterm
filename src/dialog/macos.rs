//! macOS: un `NSOpenPanel` colgado de la ventana. Aparece al momento (con `osascript` tardaba más
//! de 2 s en salir) y no bloquea el bucle de eventos.

use std::path::{Path, PathBuf};

use winit::window::Window;

/// Ficheros (varios) o una carpeta, empezando en `dir`. `done` se llama en el hilo principal.
pub fn pick(window: Option<&Window>, folder: bool, dir: Option<&Path>, done: impl Fn(Vec<PathBuf>) + Send + 'static) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK};
    use objc2_foundation::{NSString, NSURL};

    // Los eventos (y la respuesta del diálogo) llegan en el hilo principal.
    let Some(mtm) = MainThreadMarker::new() else { return };
    let ns_window = window.and_then(ffi::appkit::view).and_then(|v| v.window());
    // Si macOS no puede mostrar el diálogo, no pasa nada (antes cerraba la app de golpe).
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
        // Cancelar no hace nada.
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
