//! Sidebar file tree integration in App (view in `crate::sidebar`, data in `crate::filetree`):
//! follow the active pane's directory, load on a background thread, and open or drop items.

use super::*;
use crate::filetree::Loaded;

impl App {
    /// ⇧⌘E: show files in the sidebar (expanding it if collapsed) or, if already visible, switch
    /// back to agents.
    pub(super) fn toggle_files(&mut self) {
        if self.sidebar_width() == 0.0 {
            self.toggle_sidebar();
            // Already showing files (opening the sidebar triggered a sync) or there is no room.
            if self.sidebar_width() == 0.0 || self.sidebar.files_shown() {
                return;
            }
        }
        let i = self.sidebar.toggle_files();
        self.sidebar_intent(i);
        self.redraw();
    }

    /// Sync the tree to the active pane (if visible): switch to the new project when it changes,
    /// and reload on a background thread when `force` is set or a refresh is due.
    pub(super) fn files_sync(&mut self, force: bool) {
        if !self.sidebar.files_shown() {
            return;
        }
        // On the start screen, use its selected directory (its shell may be in another).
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

    /// Handle clicking a file in the tree: open code and text in the viewer, other files in their
    /// default app. Focus moves to the editor. Clicking the same path preserves selection and history.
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

    /// Handle dropping a tree row onto the window: same as a file dropped from Finder (inserts its
    /// path in a terminal; attaches it on the start screen).
    pub(super) fn drop_tree_file(&mut self, path: PathBuf) {
        self.sidebar.blur();
        self.drop_file(path);
        self.redraw();
    }
}
