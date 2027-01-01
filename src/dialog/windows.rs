//! El selector de ficheros de Windows usa COM en un apartamento propio.
use std::path::{Path, PathBuf};
use winit::window::Window;

pub fn pick(_window: Option<&Window>, folder: bool, dir: Option<&Path>, done: impl Fn(Vec<PathBuf>) + Send + 'static) {
    let dir = dir.map(Path::to_owned);
    let _ = std::thread::Builder::new().name("pick".into()).spawn(move || {
        let files = ffi::win32::pick(folder, dir.as_deref());
        if !files.is_empty() {
            done(files);
        }
    });
}
