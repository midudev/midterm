//! Right-click context menus, the dialogs that ask for a name or a message, saved workspace
//! layouts, and pane output export.

use std::path::{Component, Path, PathBuf};

use super::*;
use crate::contextmenu::{ContextMenu, Intent as MenuIntent, MenuCmd, MenuItem};
use crate::gitrun::Op;
use crate::layouts::{SavedLayout, SavedPane};
use crate::promptinput::{InputDialog, InputPurpose, Intent as InputIntent};

fn item(label: S, cmd: MenuCmd) -> MenuItem {
    MenuItem::Action { label: i18n::t(label).into(), hint: String::new(), enabled: true, cmd }
}

impl App {
    /// Entry for one of the app's actions, with its shortcut (`keys`, unless the user changed it).
    fn action_item(&self, label: S, action: Action, keys: &str) -> MenuItem {
        let hint = crate::keybindings::hint_for(&self.cfg.keybindings, action)
            .unwrap_or_else(|| crate::os::key_label(keys).into_owned());
        MenuItem::Action { label: i18n::t(label).into(), hint, enabled: true, cmd: MenuCmd::Do(action) }
    }

    pub(super) fn open_pane_context_menu(&mut self, pid: usize, x: f32, y: f32) {
        let Some(p) = self.panes.get(&pid) else { return };
        let enabled = p.shared.lock().term.selection.is_some();
        let edit = |label: S, keys: &str, enabled, cmd| MenuItem::Action {
            label: i18n::t(label).into(),
            hint: crate::os::key_label(keys).into_owned(),
            enabled,
            cmd,
        };
        let mut items = vec![
            edit(S::CtxCopy, "⌘C", enabled, MenuCmd::Copy),
            edit(S::CtxPaste, "⌘V", true, MenuCmd::Paste),
            self.action_item(S::CtxSelectAll, Action::SelectAll, "⌘A"),
            MenuItem::Separator,
            self.action_item(S::CtxSplitRight, Action::SplitRight, "⌥⌘D"),
            self.action_item(S::CtxSplitDown, Action::SplitDown, "⇧⌘D"),
            self.action_item(S::ActToggleBroadcast, Action::ToggleBroadcast, "⌥⇧⌘B"),
            MenuItem::Separator,
            self.action_item(S::ActFind, Action::Find, "⌘F"),
            self.action_item(S::CtxClear, Action::Clear, "⌘K"),
            item(S::CtxExportOutput, MenuCmd::ExportOutput(pid)),
        ];
        if let Some(dir) = p.cwd() {
            items.push(item(S::CtxOpenFolder, MenuCmd::OpenFolder(dir)));
        }
        items.push(MenuItem::Separator);
        items.push(self.action_item(S::ActPreferences, Action::Preferences, "⌘,"));
        self.context_menu = Some(ContextMenu::new((x, y), items));
        self.redraw();
    }

    pub(super) fn open_tab_context_menu(&mut self, i: usize, x: f32, y: f32) {
        let Some(uid) = self.tabs.get(i).map(|t| t.uid) else { return };
        let mut items = vec![
            item(S::CtxRenameSpace, MenuCmd::RenameSpace(uid)),
            item(S::CtxDuplicateSpace, MenuCmd::DuplicateSpace(uid)),
            item(S::CtxSaveLayout, MenuCmd::Do(Action::SaveLayout)),
        ];
        let others = self.tabs.len() > 1;
        if others {
            items.push(item(S::ActMoveTabToWindow, MenuCmd::Do(Action::MoveTabToWindow)));
        }
        items.push(MenuItem::Separator);
        items.push(self.action_item(S::ActCloseTab, Action::CloseTab, "⇧⌘W"));
        if others {
            items.push(item(S::CtxCloseOtherSpaces, MenuCmd::CloseOtherSpaces(uid)));
        }
        self.context_menu = Some(ContextMenu::new((x, y), items));
        self.redraw();
    }

    pub(super) fn open_tree_context_menu(&mut self, path: PathBuf, is_dir: bool, x: f32, y: f32) {
        let dir = if is_dir { path.clone() } else { path.parent().unwrap_or(&path).to_path_buf() };
        let mut items = Vec::new();
        if !is_dir {
            items.push(item(S::CtxOpen, MenuCmd::TreeOpen(path.clone())));
        }
        items.push(item(S::CtxReveal, MenuCmd::TreeReveal(path.clone())));
        items.push(item(S::CtxCopyPath, MenuCmd::TreeCopyPath(path.clone())));
        items.push(MenuItem::Separator);
        items.push(item(S::CtxNewFile, MenuCmd::TreeNewFile(dir.clone())));
        items.push(item(S::CtxNewFolder, MenuCmd::TreeNewFolder(dir)));
        if self.sidebar.files_root().is_none_or(|r| r != path.as_path()) {
            items.push(MenuItem::Separator);
            items.push(item(S::CtxRename, MenuCmd::TreeRename(path.clone())));
            items.push(item(S::CtxDelete, MenuCmd::TreeDelete(path)));
        }
        self.context_menu = Some(ContextMenu::new((x, y), items));
        self.redraw();
    }

    pub(super) fn handle_menu_intent(&mut self, intent: MenuIntent) {
        match intent {
            MenuIntent::None => return,
            MenuIntent::Redraw => {},
            MenuIntent::Close => self.context_menu = None,
            MenuIntent::Run(cmd) => {
                self.context_menu = None;
                self.run_menu_cmd(cmd);
            },
        }
        self.redraw();
    }

    fn run_menu_cmd(&mut self, cmd: MenuCmd) {
        match cmd {
            MenuCmd::Do(action) => self.do_action(action),
            MenuCmd::Copy => {
                self.copy_selection();
            },
            MenuCmd::Paste => self.paste(),
            MenuCmd::OpenFolder(dir) => crate::peek::reveal(&dir, true),
            MenuCmd::ExportOutput(pid) => self.export_pane_output(pid),
            MenuCmd::RenameSpace(uid) => self.prompt_rename_space(uid),
            MenuCmd::DuplicateSpace(uid) => {
                let cwd = self.tabs.iter().find(|t| t.uid == uid).and_then(|t| {
                    let mut ids = Vec::new();
                    t.root.panes(&mut ids);
                    ids.into_iter().find_map(|id| self.panes.get(&id).and_then(|p| p.cwd()))
                });
                self.new_space(cwd);
            },
            MenuCmd::CloseOtherSpaces(uid) => self.ask_close_other_tabs(uid),
            MenuCmd::TreeOpen(path) => {
                if let Some(pid) = self.focused_id() {
                    self.open_path(pid, &path, None);
                }
            },
            MenuCmd::TreeReveal(path) => crate::peek::reveal(&path, false),
            MenuCmd::TreeCopyPath(path) => self.clipboard.set(&path.to_string_lossy()),
            MenuCmd::TreeNewFile(dir) => {
                self.ask(S::CtxNewFile, S::FileNamePlaceholder, String::new(), InputPurpose::TreeNewFile(dir));
            },
            MenuCmd::TreeNewFolder(dir) => {
                self.ask(S::CtxNewFolder, S::FolderNamePlaceholder, String::new(), InputPurpose::TreeNewFolder(dir));
            },
            MenuCmd::TreeRename(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.ask(S::CtxRename, S::FileNamePlaceholder, name, InputPurpose::TreeRename(path));
            },
            MenuCmd::TreeDelete(path) => {
                let done = crate::os::trash(&path);
                self.tree_changed(done);
            },
        }
    }

    fn ask(&mut self, title: S, placeholder: S, initial: String, purpose: InputPurpose) {
        let title = i18n::t(title).trim_end_matches('…').into();
        self.input_dialog = Some(InputDialog::new(title, i18n::t(placeholder).into(), initial, purpose));
        self.redraw();
    }

    pub(super) fn prompt_rename_space(&mut self, uid: u64) {
        let current = self.tabs.iter().find(|t| t.uid == uid).and_then(|t| t.custom_name.clone()).unwrap_or_default();
        self.ask(S::RenameSpacePrompt, S::RenameSpacePlaceholder, current, InputPurpose::RenameSpace(uid));
    }

    pub(super) fn prompt_save_layout(&mut self) {
        let suggested = self
            .tabs
            .get(self.active)
            .and_then(|t| t.custom_name.clone())
            .or_else(|| self.focused_pane().map(|p| p.cwd_label.clone()))
            .unwrap_or_default();
        self.ask(S::SaveLayoutPrompt, S::SaveLayoutPlaceholder, suggested, InputPurpose::SaveLayout);
    }

    pub(super) fn prompt_new_worktree(&mut self) {
        let Some(cwd) = self.term_pane().and_then(|p| p.cwd()) else { return };
        self.ask(S::NewWorktreePrompt, S::NewWorktreePlaceholder, String::new(), InputPurpose::NewWorktree(cwd));
    }

    pub(super) fn prompt_git_commit(&mut self, repo: PathBuf, message: String) {
        self.ask(S::CommitPrompt, S::CommitPlaceholder, message, InputPurpose::GitCommit(repo));
    }

    pub(super) fn handle_input_intent(&mut self, intent: InputIntent) {
        match intent {
            InputIntent::None => return,
            InputIntent::Redraw => {},
            InputIntent::Cancel => self.input_dialog = None,
            InputIntent::Submit(purpose, value) => {
                self.input_dialog = None;
                self.submit_input(purpose, value);
            },
        }
        self.redraw();
    }

    fn submit_input(&mut self, purpose: InputPurpose, value: String) {
        // Only a space's name can be empty: it goes back to the automatic one.
        if let InputPurpose::RenameSpace(uid) = purpose {
            if let Some(t) = self.tabs.iter_mut().find(|t| t.uid == uid) {
                t.custom_name = (!value.is_empty()).then_some(value);
            }
            return;
        }
        if value.is_empty() {
            return;
        }
        match purpose {
            InputPurpose::RenameSpace(_) => {},
            InputPurpose::SaveLayout => self.save_current_layout(value),
            InputPurpose::NewWorktree(repo) => self.git_start(repo, Op::Worktree(value)),
            InputPurpose::GitCommit(repo) => self.git_start(repo, Op::Commit(value)),
            InputPurpose::TreeNewFile(dir) => {
                let made = new_file(&dir, &value);
                let path = made.as_ref().ok().cloned();
                self.tree_changed(made);
                if let (Some(path), Some(pid)) = (path, self.focused_id()) {
                    self.open_source(pid, path, None);
                }
            },
            InputPurpose::TreeNewFolder(dir) => {
                let made = inside(&dir, &value).and_then(|p| std::fs::create_dir_all(p).map_err(|e| e.to_string()));
                self.tree_changed(made);
            },
            InputPurpose::TreeRename(path) => self.tree_changed(rename(&path, &value)),
        }
    }

    fn tree_changed<T>(&mut self, done: Result<T, String>) {
        if let Err(e) = done {
            self.toast(e);
        }
        self.files_sync(true);
    }

    fn save_current_layout(&mut self, name: String) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        // Only terminals are saved, not browsers or panels.
        let mut ids = Vec::new();
        tab.root.panes(&mut ids);
        let (terms, others): (Vec<usize>, Vec<usize>) = ids.into_iter().partition(|id| self.panes.contains_key(id));
        let root = others.into_iter().try_fold(tab.root.clone(), |root, id| root.remove(id));
        let Some(root) = root.filter(|_| !terms.is_empty()) else { return };
        let mut ids = Vec::new();
        root.panes(&mut ids);
        let cwd = |id| self.panes.get(&id).and_then(|p| p.cwd()).unwrap_or_else(config::home_dir);
        let panes = ids.iter().map(|&id| SavedPane { cwd: cwd(id).to_string_lossy().into_owned(), command: None });
        let layout =
            SavedLayout { name: name.clone(), panes: panes.collect(), shape: crate::layouts::shape(&root.tree) };
        let message = match crate::layouts::save(layout) {
            Ok(()) => i18n::tf(S::LayoutSavedToast, &[&name]),
            Err(e) => e,
        };
        self.toast(message);
    }

    pub(super) fn open_saved_layout(&mut self, layout: &SavedLayout) {
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let mut ids = Vec::new();
        for saved in &layout.panes {
            let Some(id) = self.spawn_pane(Some(PathBuf::from(&saved.cwd)), dims) else { continue };
            if let (Some(cmd), Some(p)) = (&saved.command, self.panes.get(&id)) {
                p.write(format!("{cmd}\r").into_bytes());
            }
            ids.push(id);
        }
        let Some(&first) = ids.first() else { return };
        // The tree only fits if every pane opened.
        let tree = (ids.len() == layout.panes.len()).then(|| crate::layouts::tree(&layout.shape, &ids)).flatten();
        let tree = tree.unwrap_or_else(|| Node::leaf(first));
        let mut placed = Vec::new();
        tree.panes(&mut placed);
        let mut tab = Tab::new(tree.into(), first, None);
        tab.custom_name = Some(layout.name.clone());
        self.animate_space(self.tabs.len());
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.stats = None;
        for id in ids.into_iter().filter(|id| !placed.contains(id)) {
            self.insert_auto_card(id, None);
        }
        self.structure_changed();
    }

    pub(super) fn open_worktree(&mut self, path: PathBuf, branch: Option<String>) {
        self.new_space(Some(path));
        if let Some(t) = self.tabs.get_mut(self.active).filter(|_| branch.is_some()) {
            t.custom_name = branch;
        }
    }

    pub(super) fn export_pane_output(&mut self, pid: usize) {
        use std::io::Write;
        let Some(p) = self.panes.get(&pid) else { return };
        let text = {
            let s = p.shared.lock();
            let from = Point::new(s.term.topmost_line(), Column(0));
            s.term.bounds_to_string(from, Point::new(s.term.bottommost_line(), s.term.last_column()))
        };
        let secs = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = p.cwd().unwrap_or_else(config::home_dir).join(format!("midterm-output-{secs}.txt"));
        // Never over something that already exists.
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut f| f.write_all(text.trim_end().as_bytes()).and_then(|()| f.write_all(b"\n")));
        self.toast(match written {
            Ok(()) => i18n::tf(S::ExportedToast, &[&crate::diff::tilde(&path)]),
            Err(e) => e.to_string(),
        });
    }

    pub(super) fn open_project_search(&mut self) {
        let cwd = self
            .sidebar
            .files_root()
            .map(PathBuf::from)
            .or_else(|| self.focused_pane().and_then(|p| p.cwd()).map(|d| crate::filetree::project_root(&d)))
            .unwrap_or_else(config::home_dir);
        let proxy = self.proxy.clone();
        self.project_search = Some(crate::projectsearch::ProjectSearch::new(cwd, move |id, hits| {
            let _ = proxy.send_event(UserEvent::ProjectHits(id, hits));
        }));
        self.redraw();
    }

    pub(super) fn project_hits(&mut self, id: u64, hits: Vec<crate::projectsearch::Hit>) {
        if !self.switch_to_project_search(id) {
            return;
        }
        if let Some(search) = self.project_search.as_mut() {
            search.loaded(id, hits);
            self.redraw();
        }
    }

    pub(super) fn handle_project_search_intent(&mut self, intent: crate::projectsearch::Intent) {
        match intent {
            crate::projectsearch::Intent::None => {},
            crate::projectsearch::Intent::Redraw => self.redraw(),
            crate::projectsearch::Intent::Close => {
                self.project_search = None;
                self.redraw();
            },
            crate::projectsearch::Intent::Open(path, line) => {
                self.project_search = None;
                if let Some(pid) = self.focused_id() {
                    self.open_source(pid, path, Some(line));
                }
                self.redraw();
            },
        }
    }
}

/// `name` inside `dir`. It may have folders (`src/new.rs`), but never leave `dir`.
fn inside(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    let normal = path.components().all(|c| matches!(c, Component::Normal(_)));
    // On Windows, `file:stream` writes into another file.
    if !normal || name.contains('\0') || (cfg!(windows) && name.contains(':')) {
        return Err(i18n::t(S::BadFileName).into());
    }
    Ok(dir.join(path))
}

fn new_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = inside(dir, name)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    match std::fs::OpenOptions::new().create_new(true).write(true).open(&path) {
        Ok(_) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(i18n::t(S::NameTaken).into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Renames without moving it to another folder or replacing what was already there.
fn rename(path: &Path, name: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("path")?;
    let target = inside(parent, name)?;
    if target.parent() != Some(parent) {
        return Err(i18n::t(S::BadFileName).into());
    }
    // Changing only the case finds itself where the disk ignores it.
    let itself = || path.canonicalize().is_ok_and(|a| target.canonicalize().is_ok_and(|b| a == b));
    if target.symlink_metadata().is_ok() && !itself() {
        return Err(i18n::t(S::NameTaken).into());
    }
    std::fs::rename(path, &target).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_files_stay_inside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(new_file(dir, "src/a.rs").unwrap(), dir.join("src/a.rs"));
        // Two dots inside a name are fine.
        assert!(new_file(dir, "a..b").is_ok());
        for bad in ["/tmp/x", "../x", "a/../../x", ".", ""] {
            assert!(inside(dir, bad).is_err() || bad.is_empty(), "{bad}");
        }
        std::fs::write(dir.join("keep"), "1").unwrap();
        assert!(new_file(dir, "keep").is_err());
        assert_eq!(std::fs::read_to_string(dir.join("keep")).unwrap(), "1");
    }

    #[test]
    fn renaming_never_replaces_another_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        assert!(rename(&a, "b").is_err());
        assert!(rename(&a, "sub/c").is_err());
        assert!(rename(&a, "../c").is_err());
        assert_eq!(
            (std::fs::read_to_string(&a).unwrap(), std::fs::read_to_string(&b).unwrap()),
            ("a".into(), "b".into())
        );
        rename(&a, "A").unwrap();
        rename(&tmp.path().join("A"), "c").unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("c")).unwrap(), "a");
    }
}
