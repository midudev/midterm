//! Archivar agentes y recuperarlos dentro de la App (los datos están en `crate::archive`; la
//! lista, en la barra lateral). Archivar apunta la conversación y cierra su panel (cerrar a mano
//! un panel con un agente en marcha también lo archiva); recuperarla abre una pestaña con lo que
//! se veía y la reanuda.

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
        if !self.switch_to_pane(pane) || !self.can_close_terminal(pane) {
            return;
        }
        if let Some((entry, screen)) = self.archive_snapshot(pane, false) {
            let cwd = entry.cwd.as_ref().map(PathBuf::from);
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

    /// Antes de cerrar a mano paneles de la ventana actual (⌘W, la pestaña, la ventana): los que
    /// tienen un agente en marcha se archivan, para poder recuperar luego su conversación. Si no
    /// se puede, se avisa, pero se cierran igual. Los que siguen vivos por si se deshace el cierre
    /// se archivan cuando mueren (ver `reopenglue`). Devuelve los archivados: panel e id.
    pub(super) fn archive_on_close(&mut self, ids: &[usize]) -> Vec<(usize, u64)> {
        let mut done = Vec::new();
        for &id in ids {
            if self.closed.holds(id) {
                continue;
            }
            let Some((entry, screen)) = self.archive_snapshot(id, true) else { continue };
            match self.archive.add(entry, &screen) {
                Ok(n) => {
                    crate::notify::clear(id);
                    done.push((id, n));
                },
                Err(e) => self.toast(i18n::tf(S::ArchiveFailed, &[&e])),
            }
        }
        // La cuenta de las archivadas está en la barra lateral de todas las ventanas.
        if !done.is_empty() {
            self.redraw_all();
        }
        done
    }

    /// Lo que se apunta en el archivo del panel `pane` (de la ventana actual): qué agente era, su
    /// conversación y lo que se veía. Con `running`, solo si tiene un agente en marcha.
    fn archive_snapshot(&mut self, pane: usize, running: bool) -> Option<(Entry, Vec<u8>)> {
        let p = self.panes.get_mut(&pane)?;
        let status = crate::agentstatus::status(&p.shared.lock(), p.agent, Instant::now());
        let pids = p.foreground_pids();
        let mut agent = p.agent.or(status.as_ref().and_then(|s| s.agent));
        let mut session = None;
        if let Some(id) = restore::claude_session(&pids) {
            (agent, session) = (Some(Agent::Claude), Some(id));
        } else if agent == Some(Agent::Codex) {
            session = crate::archive::codex_session(&pids);
        }
        if running && (pids.is_empty() || agent.is_none() && status.is_none()) {
            return None;
        }
        // La carpeta del panel solo se pone al día en cada prompt: el agente puede haber
        // arrancado tras un `cd`.
        p.refresh_cwd_label();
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
        Some((Entry { blocks, ..entry }, screen))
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
            self.tabs.push(Tab::new(Node::leaf(pid).into(), pid, None));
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
