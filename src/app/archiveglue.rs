//! Archivar agentes y recuperarlos dentro de la App (los datos están en `crate::archive`; la
//! lista, en la barra lateral). Archivar apunta la conversación y cierra su panel; recuperarla
//! abre una pestaña con lo que se veía y la reanuda.

use super::*;
use crate::agents::Agent;
use crate::archive::Entry;
use crate::restore;

impl App {
    /// Archiva el agente del panel `pane` (de cualquier ventana) y cierra el panel. Si era lo
    /// último de su ventana, queda en ella una sesión nueva en la misma carpeta: archivar no
    /// cierra ventanas (ni midterm).
    pub(super) fn archive_agent(&mut self, pane: usize) {
        let back = self.cur_id();
        if !self.switch_to_pane(pane) {
            return;
        }
        // La carpeta del panel solo se pone al día en cada prompt: el agente puede haber
        // arrancado tras un `cd`.
        if let Some(p) = self.panes.get_mut(&pane) {
            p.refresh_cwd_label();
        }
        let saved = self.panes.get(&pane).map(|p| {
            let status = crate::agentstatus::status(&p.shared.lock(), p.agent, Instant::now());
            let pids = p.foreground_pids();
            let mut agent = p.agent.or(status.as_ref().and_then(|s| s.agent));
            let mut session = None;
            if let Some(id) = restore::claude_session(&pids) {
                (agent, session) = (Some(Agent::Claude), Some(id));
            } else if agent == Some(Agent::Codex) {
                session = crate::archive::codex_session(&pids);
            }
            let cwd = p.cwd();
            let entry = Entry {
                agent: agent.map(|a| format!("{a:?}")),
                name: status.map(|s| s.name).or_else(|| agent.map(|a| format!("{a:?}"))).unwrap_or_default(),
                title: super::pane_topic(p),
                cwd: cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
                project: p.cwd_label.clone(),
                archived: restore::now_secs(),
                session,
                ..Default::default()
            };
            // Lo que se reanuda vuelve a contarse solo: su bloque no se guarda (ver `capture`).
            let (screen, blocks) = restore::capture(&mut p.shared.lock(), entry.command().is_some());
            (Entry { blocks, ..entry }, screen, cwd)
        });
        if let Some((entry, screen, cwd)) = saved {
            match self.archive.add(entry, &screen) {
                Ok(_) => {
                    self.close_pane(pane);
                    crate::notify::clear(pane);
                    if self.tabs.is_empty() {
                        self.new_home_tab(cwd);
                    }
                },
                Err(e) => self.toast(i18n::tf(S::ArchiveFailed, &[&e])),
            }
        }
        if let Some(id) = back {
            self.switch_to(id);
        }
        self.redraw_all();
    }

    /// Recupera la conversación archivada `id` en una pestaña nueva de la ventana actual: lo que
    /// se veía, con un aviso de cuándo se archivó, y la conversación reanudada (si se sabe cómo).
    pub(super) fn restore_archived(&mut self, id: u64) {
        let Some((e, mut screen)) = self.archive.open(id) else {
            self.redraw();
            return;
        };
        let mut blocks = e.blocks.clone();
        let mut banner = None;
        if !screen.is_empty() {
            let when = restore::local_time(e.archived, i18n::t(S::SessionDate));
            let text = i18n::tf(S::ArchiveRestored, &[&when]);
            banner = Some(restore::add_banner(&mut screen, &mut blocks, &text));
        }
        let restored = restore::Restored { screen, blocks, run: e.command(), banner };
        // Si la carpeta ya no está, la shell abre donde pueda (la home).
        let cwd = e.cwd.as_ref().map(PathBuf::from).filter(|p| p.is_dir());
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let pid = self.next_id;
        self.next_id += 1;
        if self.spawn_pane_as(pid, cwd, dims, Some(restored)) {
            self.archive.forget(id);
            self.tabs.push(Tab { root: Node::leaf(pid), focused: pid, activity: None });
            self.active = self.tabs.len() - 1;
            self.sidebar.blur();
            self.structure_changed();
        }
        self.archive_changed();
    }

    /// Borra del archivo la conversación `id` (sin recuperarla).
    pub(super) fn forget_archived(&mut self, id: u64) {
        self.archive.forget(id);
        self.archive_changed();
    }

    /// Borra todo el archivo.
    pub(super) fn empty_archive(&mut self) {
        self.archive.clear();
        self.archive_changed();
    }

    /// Sin nada archivado ya no hay nada que ver ahí: la barra vuelve a los agentes.
    fn archive_changed(&mut self) {
        if self.archive.entries.is_empty() {
            self.sidebar.show_agents();
        }
        self.redraw_all();
    }
}
