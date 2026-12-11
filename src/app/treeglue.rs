//! Los ficheros de la barra lateral dentro de la App (la vista está en `crate::sidebar`, los datos
//! en `crate::filetree`): seguir la carpeta del panel activo, leer en otro hilo y abrir o soltar
//! lo que se pulsa.

use super::*;
use crate::filetree::Loaded;

impl App {
    /// ⇧⌘E: los ficheros en la barra lateral (desplegándola si está plegada) o, si ya se ven, de
    /// vuelta a los agentes.
    pub(super) fn toggle_files(&mut self) {
        if self.sidebar_width() == 0.0 {
            self.toggle_sidebar();
            // Ya estaba en los ficheros (y abrirla los ha leído) o no cabe.
            if self.sidebar_width() == 0.0 || self.sidebar.files_shown() {
                return;
            }
        }
        let i = self.sidebar.toggle_files();
        self.sidebar_intent(i);
        self.redraw();
    }

    /// El árbol sigue al panel activo (si se ve): si ha cambiado de proyecto pasa al nuevo y, con
    /// `force` o llegada la hora del repaso, lo relee en otro hilo.
    pub(super) fn files_sync(&mut self, force: bool) {
        if !self.sidebar.files_shown() {
            return;
        }
        // En la pantalla de inicio, la carpeta elegida en ella (su shell puede estar en otra).
        let id = self.focused_id();
        let cwd = id
            .and_then(|id| self.homes.get(&id).map(|h| h.cwd().to_path_buf()))
            .or_else(|| self.focused_pane().and_then(|p| p.cwd()));
        let before = self.sidebar.files_root().map(PathBuf::from);
        if let Some(job) = self.sidebar.files_sync(cwd.as_deref(), force, Instant::now()) {
            crate::filetree::spawn(job, self.proxy.clone());
        }
        if self.sidebar.files_root() != before.as_deref() {
            self.redraw();
        }
    }

    pub(super) fn spawn_files(&mut self, job: crate::filetree::Job) {
        crate::filetree::spawn(job, self.proxy.clone());
    }

    pub(super) fn files_loaded(&mut self, l: Loaded) {
        if !self.switch_to_files(l.gen()) {
            return;
        }
        let (changed, again) = self.sidebar.files_loaded(l, Instant::now());
        if let Some(job) = again {
            self.spawn_files(job);
        }
        if changed {
            self.redraw();
        }
    }

    /// Un fichero pulsado en el árbol: el código y el texto, en el visor; lo demás, con su app. El
    /// teclado pasa al editor. Volver a pulsar la misma ruta conserva la selección y el historial.
    pub(super) fn open_tree_file(&mut self, path: PathBuf) {
        if !crate::source::supported(&path) || !path.is_file() {
            crate::peek::reveal(&path, true);
            return;
        }
        let Some(pid) = self.focused_id() else { return };
        if let Some(view) =
            self.file_panel.as_mut().filter(|v| v.file.as_ref().is_some_and(|f| f.pane == pid && f.path == path))
        {
            self.sidebar.blur();
            let intent = view.unfold();
            self.diff_intent(intent);
            self.load_source();
        } else {
            self.open_source(pid, path, None);
        }
    }

    /// Una fila del árbol soltada en la ventana: como un fichero que llega del Finder (en un
    /// terminal, su ruta; en la pantalla de inicio, se adjunta).
    pub(super) fn drop_tree_file(&mut self, path: PathBuf) {
        self.sidebar.blur();
        self.drop_file(path);
        self.redraw();
    }
}
