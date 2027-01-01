//! El menú de ramas en la App: abrirlo al pulsar el chip de la rama del prompt, llevarle el
//! teclado, el ratón y la rueda, dibujarlo y escribir el `git switch` en la shell del panel.

use std::time::Duration;

use alacritty_terminal::term::cell::Hyperlink;
use winit::event::{KeyEvent, MouseScrollDelta};
use winit::window::CursorIcon;

use super::App;
use crate::branches::{self, BranchMenu, Intent};
use crate::draw::Ctx;
use crate::i18n::{self, S};
use crate::layout::Rect;
use crate::pane::UserEvent;

/// Un chip de git del prompt bajo el ratón.
pub(super) struct GitChip {
    /// El de la rama (si no, el de los cambios).
    pub branch: bool,
    /// Su marca: con ella se resalta al dibujarlo.
    pub link: Hyperlink,
    /// Lo que ocupa su fondo, respecto al panel.
    pub anchor: Rect,
}

/// Lo que se espera a git para abrir el menú ya con las ramas: casi siempre le sobra.
const LIST_WAIT: Duration = Duration::from_millis(60);

impl App {
    /// ¿Cae ese punto (en píxeles) sobre un chip de git del prompt (rama o cambios)? Lo mide
    /// `draw::clickable_chip_at`, con lo mismo que se dibuja.
    pub(super) fn git_chip_hit(&self, pid: usize, rect: Rect, x: f32, y: f32) -> Option<GitChip> {
        let g = self.gfx.as_ref()?;
        let p = self.panes.get(&pid)?;
        let pad = self.cfg.grid_pad(g.scale);
        let s = p.shared.lock();
        let origin = crate::draw::grid_origin(&s.term, rect, pad, g.fonts.cell_h);
        let c = crate::draw::clickable_chip_at(&s.term, origin, &g.fonts, x, y)?;
        let anchor = Rect::new(c.rect.x - rect.x, c.rect.y - rect.y, c.rect.w, c.rect.h);
        Some(GitChip { branch: c.branch, link: c.link, anchor })
    }

    /// Pulsar el chip de la rama abre el menú de ramas colgado de él.
    pub(super) fn open_branches(&mut self, pid: usize, chip: GitChip) {
        let Some(cwd) = self.panes.get(&pid).and_then(|p| p.cwd()) else { return };
        let id = super::diffglue::next_gen();
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new().name("branches".into()).spawn(move || {
            // Si ya no se esperan, el menú está abierto sin ellas: se le mandan.
            if let Err(late) = tx.send(branches::list(&cwd)) {
                let _ = proxy.send_event(UserEvent::Branches { pane: pid, id, list: late.0 });
            }
        });
        let list = match spawned {
            Ok(_) => rx.recv_timeout(LIST_WAIT).unwrap_or_else(|_| Err(i18n::t(S::BranchesLoading).into())),
            Err(e) => Err(e.to_string()),
        };
        self.branches = Some(BranchMenu::new(pid, id, chip.anchor, list));
        self.branch_chip = Some(chip.link);
        self.history = None;
        self.redraw();
    }

    /// Las ramas que han tardado: al menú que las espera, si sigue abierto.
    pub(super) fn branches_loaded(&mut self, pid: usize, id: u64, list: Result<Vec<branches::Branch>, String>) {
        if !self.switch_to_pane(pid) {
            return;
        }
        if let Some(m) = self.branches.as_mut().filter(|m| m.id == id) {
            m.fill(list);
            self.redraw();
        }
    }

    fn branch_intent(&mut self, i: Intent) {
        match i {
            Intent::None => return,
            Intent::Redraw => {},
            Intent::Close => self.branches = None,
            Intent::Switch(branch) => {
                if let Some(m) = self.branches.take() {
                    self.switch_branch(m.pane, &branch);
                }
            },
        }
        self.redraw();
    }

    /// Escribe la orden en el prompt del panel (en lugar de lo que hubiera) y la ejecuta. Con
    /// algo en marcha no se le escribe encima: se copia y se avisa.
    fn switch_branch(&mut self, pid: usize, branch: &branches::Branch) {
        let Some(p) = self.panes.get(&pid) else { return };
        let Some(cmd) = branches::switch_command(branch, &p.shell_name) else { return };
        let ready = p.shared.lock().ready();
        if ready {
            let mut bytes = crate::input::clear_command(&p.shell_name).to_vec();
            bytes.extend_from_slice(cmd.as_bytes());
            bytes.push(b'\r');
            p.write(bytes);
        } else {
            self.clipboard.set(&cmd);
            self.toast(i18n::t(S::CommandRunningCopied));
        }
    }

    /// Teclas con el menú abierto. False si no son suyas (un atajo con ⌘): lo cierra y siguen.
    pub(super) fn branch_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(m) = self.branches.as_mut() else { return false };
        match m.key(ev, self.mods) {
            Some(i) => {
                self.branch_intent(i);
                true
            },
            None => {
                self.branches = None;
                self.redraw();
                false
            },
        }
    }

    /// Un clic con el menú abierto es suyo: dentro elige, fuera lo cierra.
    pub(super) fn branch_press(&mut self, x: f32, y: f32, left: bool) -> bool {
        let Some(m) = self.branches.as_mut() else { return false };
        let i = if left || !m.contains(x, y) { m.press(x, y) } else { Intent::None };
        self.branch_intent(i);
        true
    }

    /// Ratón encima del menú: resalta la rama. True si está dentro (lo de debajo no se entera).
    pub(super) fn branch_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let Some(m) = self.branches.as_mut() else { return false };
        let inside = m.contains(x, y);
        let (changed, on_row) = m.mouse_move(x, y);
        if changed {
            self.redraw();
        }
        if inside {
            self.set_cursor_icon(if on_row { CursorIcon::Pointer } else { CursorIcon::Default });
        }
        inside
    }

    /// La rueda sobre el menú lo recorre; fuera, lo cierra (y sigue hacia lo de debajo).
    pub(super) fn branch_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let row_h = self.gfx.as_ref().map_or(24.0, |g| (g.fonts.cell(crate::font::UI).h * 1.75).round());
        let (x, y) = self.mouse.pos;
        let Some(m) = self.branches.as_mut() else { return false };
        if !m.contains(x, y) {
            self.branches = None;
            self.redraw();
            return false;
        }
        let rows = match delta {
            MouseScrollDelta::LineDelta(_, dy) => dy,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / row_h,
        };
        if m.scroll(rows) {
            self.redraw();
        }
        true
    }
}

/// Dibuja el menú, si lo hay, colgado del chip de su panel. Sin el panel a la vista, se cierra.
pub(super) fn draw_branches(ctx: &mut Ctx, menu: &mut Option<BranchMenu>, pane: Option<Rect>, area: Rect) {
    let Some(m) = menu.as_mut() else { return };
    match pane {
        Some(r) => m.draw(ctx, r, area),
        None => *menu = None,
    }
}
