//! Los ficheros en la barra lateral: el árbol de la carpeta del proyecto del panel activo (la del
//! repositorio o, fuera de uno, la del terminal), que lo sigue al cambiar de panel o de carpeta.
//! Los datos y lo que se lee en otro hilo están en `crate::filetree`.
//!
//! Cada fila lleva el logo de su tecnología (o un icono) y lo que dice git: el nombre en el color
//! de su cambio con la letra del panel de cambios a la derecha (M, A, U, R), un punto en las
//! carpetas con cambios dentro y lo ignorado apagado. Con algo en el buscador, en vez del árbol,
//! los ficheros de todo el proyecto que casan.
//!
//! Clic en una carpeta la despliega; en un fichero, lo abre en el visor (⌘ clic: en el Finder).
//! Arrastrar una fila a un terminal escribe su ruta, como soltar un fichero del Finder.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use crate::config::Color;
use crate::diff::Status;
use crate::draw::Ctx;
use crate::fileicons::{self, Symbol};
use crate::filetree::{self, Entry, Git, Job, Loaded};
use crate::font;
use crate::i18n::{t, S};
use crate::icons::Icon;
use crate::layout::Rect;
use crate::renderer::{L_TERM, L_TOP};
use crate::smart;

/// Mientras se ve, cada cuánto se relee lo desplegado y lo que dice git (más si tarda: ver
/// `Tree::loaded`).
const POLL: Duration = Duration::from_secs(3);
/// Un trabajo que no vuelve en este tiempo se da por perdido.
const LOST: Duration = Duration::from_secs(30);
/// La lista del buscador se vuelve a pedir al buscar si tiene más de esto.
const LIST_AGE: Duration = Duration::from_secs(10);
/// Lo que hay que mover el ratón con el botón pulsado para que cuente como arrastrar (en puntos).
const DRAG_SLOP: f32 = 4.0;
/// Resultados del buscador, como mucho.
const MAX_RESULTS: usize = 300;

static GEN: AtomicU64 = AtomicU64::new(1);

fn next_gen() -> u64 {
    GEN.fetch_add(1, Ordering::Relaxed)
}

/// Lo que pide el árbol.
#[derive(Debug)]
pub(super) enum Act {
    None,
    Redraw,
    /// Volver a leer ya (se ha desplegado una carpeta: falta saber qué ignora git de ella).
    Sync,
    Open(PathBuf),
    Reveal(PathBuf),
    /// Se ha soltado una fila fuera de la barra.
    Drop(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    /// Una carpeta que no se ha podido leer: la fila lo dice.
    Error,
}

struct Row {
    path: PathBuf,
    depth: u16,
    kind: Kind,
    symbol: OnceCell<Option<Symbol>>,
}

impl Row {
    fn new(path: PathBuf, depth: u16, kind: Kind) -> Self {
        Self { path, depth, kind, symbol: OnceCell::new() }
    }

    fn icon(&self) -> EntryIcon {
        let folder = self.kind == Kind::Dir;
        let symbol = *self.symbol.get_or_init(|| fileicons::of(&self.path, folder));
        EntryIcon { folder, symbol }
    }
}

/// El botón pulsado sobre una fila, aún sin soltar.
struct Press {
    icon: EntryIcon,
    path: PathBuf,
    at: (f32, f32),
    cmd: bool,
}

#[derive(Default)]
pub(super) struct Tree {
    /// La carpeta que se enseña.
    root: Option<PathBuf>,
    dirs: HashMap<PathBuf, Result<Vec<Entry>, String>>,
    git: Option<Git>,
    /// Las carpetas desplegadas (de todos los proyectos: al volver a uno siguen igual).
    expanded: HashSet<PathBuf>,
    /// El trabajo de releer que está en marcha (su número y desde cuándo) y si hay que repetirlo
    /// al acabar.
    pending: Option<(u64, Instant)>,
    again: bool,
    /// Cuándo toca el siguiente repaso, y cada cuánto.
    due: Option<Instant>,
    poll: Duration,
    /// Todos los ficheros (relativos) para el buscador, y desde cuándo.
    files: Option<(Vec<String>, Instant)>,
    listing: Option<(u64, Instant)>,
    rows: Vec<Row>,
    /// Hay que rehacer `rows` (y con qué búsqueda se hicieron).
    stale: bool,
    built_for: String,
    selected: Option<PathBuf>,
    hover: Option<usize>,
    scroll: f32,
    /// Hay que asegurarse de que se ve la fila elegida (tras moverse con el teclado).
    reveal: bool,
    body: Rect,
    /// Alto de cada fila y dónde empiezan (bajo la cabecera con la raíz).
    row_h: f32,
    first_y: f32,
    content_h: f32,
    press: Option<Press>,
    /// La fila que se arrastra y dónde está el ratón.
    drag: Option<(PathBuf, EntryIcon, f32, f32)>,
}

impl Tree {
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Lo buscado ha cambiado: arriba del todo y sin fila elegida.
    pub(super) fn reset(&mut self) {
        self.selected = None;
        self.scroll = 0.0;
        self.stale = true;
    }

    /// Espera el resultado de este trabajo.
    pub(super) fn expects(&self, gen: u64) -> bool {
        self.pending.is_some_and(|(g, _)| g == gen) || self.listing.is_some_and(|(g, _)| g == gen)
    }

    /// Cuándo toca releer (para despertar a tiempo).
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Sigue al panel activo, que está en `cwd`: si es otro proyecto, el árbol pasa a él (y su raíz
    /// se lee ya). Devuelve el trabajo de releer si toca: con `force` (algo ha podido cambiar: un
    /// comando que acaba, volver a la ventana…) o porque ya es la hora del repaso.
    pub(super) fn sync(&mut self, cwd: Option<&Path>, force: bool, now: Instant) -> Option<Job> {
        let mut force = force;
        if let Some(cwd) = cwd {
            let root = filetree::project_root(cwd);
            if self.root.as_ref() != Some(&root) {
                self.switch_root(root);
                force = true;
            }
        }
        let root = self.root.clone()?;
        if self.pending.is_some_and(|(_, since)| now.duration_since(since) < LOST) {
            self.again |= force;
            return None;
        }
        if !force && self.due.is_some_and(|d| now < d) {
            return None;
        }
        let gen = next_gen();
        self.pending = Some((gen, now));
        self.again = false;
        self.due = None;
        let mut dirs = vec![root.clone()];
        dirs.extend(self.expanded.iter().filter(|d| self.shown_dir(&root, d)).cloned());
        Some(Job::Refresh { gen, root, dirs })
    }

    /// Una carpeta desplegada de `root` cuyas carpetas de arriba también lo están (se ve).
    fn shown_dir(&self, root: &Path, d: &Path) -> bool {
        d != root
            && d.starts_with(root)
            && d.ancestors().skip(1).take_while(|a| *a != root).all(|a| self.expanded.contains(a))
    }

    fn switch_root(&mut self, root: PathBuf) {
        self.dirs.clear();
        self.git = None;
        self.files = None;
        self.listing = None;
        self.pending = None;
        self.again = false;
        self.due = None;
        self.hover = None;
        self.press = None;
        self.drag = None;
        self.reset();
        // Lo que se va a ver, ya: git llega enseguida.
        let shown: Vec<PathBuf> = self.expanded.iter().filter(|d| self.shown_dir(&root, d)).cloned().collect();
        for d in std::iter::once(root.clone()).chain(shown) {
            let r = filetree::read_dir(&d);
            self.dirs.insert(d, r);
        }
        self.root = Some(root);
    }

    /// Ha llegado algo de otro hilo. Devuelve si hay que repintar y, si mientras tanto se pidió
    /// releer, el trabajo.
    pub(super) fn loaded(&mut self, l: Loaded, now: Instant) -> (bool, Option<Job>) {
        match l {
            Loaded::Refresh(snap) => {
                let snap = *snap;
                if self.pending.map(|(g, _)| g) != Some(snap.gen) {
                    return (false, None);
                }
                self.pending = None;
                // Si es caro (un repo enorme), se repasa menos.
                self.poll = POLL.max(snap.took * 10);
                self.due = Some(now + self.poll);
                let mut changed = false;
                if self.root.as_ref() == Some(&snap.root) {
                    for (d, r) in snap.dirs {
                        if self.dirs.get(&d) != Some(&r) {
                            self.dirs.insert(d, r);
                            changed = true;
                        }
                    }
                    if self.git != snap.git {
                        self.git = snap.git;
                        changed = true;
                    }
                }
                self.stale |= changed;
                let again = std::mem::take(&mut self.again).then(|| self.sync(None, true, now)).flatten();
                (changed, again)
            },
            Loaded::List { gen, root, files } => {
                if self.listing.map(|(g, _)| g) != Some(gen) {
                    return (false, None);
                }
                self.listing = None;
                if self.root.as_ref() != Some(&root) {
                    return (false, None);
                }
                self.files = Some((files, now));
                self.stale = true;
                (true, None)
            },
        }
    }

    /// Para el buscador: pide la lista de todos los ficheros si no la tiene (o es vieja).
    pub(super) fn list_job(&mut self, now: Instant) -> Option<Job> {
        let root = self.root.clone()?;
        if self.listing.is_some_and(|(_, since)| now.duration_since(since) < LOST) {
            return None;
        }
        if self.files.as_ref().is_some_and(|(_, at)| now.duration_since(*at) < LIST_AGE) {
            return None;
        }
        let gen = next_gen();
        self.listing = Some((gen, now));
        Some(Job::List { gen, root })
    }

    // ───────────────────────── Filas ─────────────────────────

    /// Rehace las filas si algo ha cambiado: el árbol con lo desplegado o, buscando, los ficheros
    /// que casan.
    fn build(&mut self, query: &str) {
        if !self.stale && self.built_for == query {
            return;
        }
        self.stale = false;
        self.built_for = query.to_string();
        self.rows.clear();
        let Some(root) = self.root.clone() else { return };
        if !query.is_empty() {
            if let Some((files, _)) = &self.files {
                for i in filetree::search(files, query, MAX_RESULTS) {
                    self.rows.push(Row::new(root.join(&files[i]), 0, Kind::File));
                }
            }
            return;
        }
        let mut rows = std::mem::take(&mut self.rows);
        push_children(&mut rows, &self.dirs, &self.expanded, &root, 0);
        self.rows = rows;
    }

    fn rel(&self, path: &Path) -> String {
        self.root.as_deref().and_then(|r| filetree::rel(r, path)).unwrap_or_default()
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.path == path)
    }

    fn select(&mut self, i: usize) -> Act {
        if let Some(r) = self.rows.get(i) {
            self.selected = Some(r.path.clone());
            self.reveal = true;
        }
        Act::Redraw
    }

    /// Despliega o pliega la carpeta `path`.
    fn toggle(&mut self, path: &Path) -> Act {
        self.stale = true;
        if self.expanded.remove(path) {
            return Act::Redraw;
        }
        self.expanded.insert(path.to_path_buf());
        let r = filetree::read_dir(path);
        self.dirs.insert(path.to_path_buf(), r);
        Act::Sync
    }

    /// Hay algo desplegado (para el botón de plegarlo todo).
    pub(super) fn any_expanded(&self) -> bool {
        self.root.as_ref().is_some_and(|root| self.expanded.iter().any(|d| d.starts_with(root)))
    }

    pub(super) fn fold_all(&mut self) {
        if let Some(root) = &self.root {
            self.expanded.retain(|d| !d.starts_with(root));
        }
        self.stale = true;
        self.reveal = true;
    }

    // ───────────────────────── Teclado ─────────────────────────

    pub(super) fn key(&mut self, ev: &KeyEvent, mods: ModifiersState, query: &str) -> Act {
        if mods.control_key() || mods.alt_key() {
            return Act::None;
        }
        self.build(query);
        let n = self.rows.len();
        let cur = self.selected.as_deref().and_then(|p| self.index_of(p));
        let key = match &ev.logical_key {
            Key::Named(k) => Some(*k),
            _ => match ev.key_without_modifiers().as_ref() {
                Key::Character("j") => Some(NamedKey::ArrowDown),
                Key::Character("k") => Some(NamedKey::ArrowUp),
                Key::Character("l") => Some(NamedKey::ArrowRight),
                Key::Character("h") => Some(NamedKey::ArrowLeft),
                _ => None,
            },
        };
        let Some(key) = key else { return Act::None };
        if n == 0 {
            return Act::None;
        }
        match key {
            NamedKey::ArrowDown => self.select(cur.map_or(0, |i| (i + 1).min(n - 1))),
            NamedKey::ArrowUp => self.select(cur.map_or(n - 1, |i| i.saturating_sub(1))),
            NamedKey::Home => self.select(0),
            NamedKey::End => self.select(n - 1),
            NamedKey::PageDown => self.select(cur.map_or(0, |i| (i + 10).min(n - 1))),
            NamedKey::PageUp => self.select(cur.map_or(0, |i| i.saturating_sub(10))),
            // → despliega la carpeta; desplegada, baja a lo primero de dentro.
            NamedKey::ArrowRight => {
                let Some(i) = cur else { return self.select(0) };
                let row = &self.rows[i];
                if row.kind != Kind::Dir {
                    return Act::None;
                }
                if self.expanded.contains(&row.path) {
                    let depth = row.depth;
                    return match self.rows.get(i + 1) {
                        Some(next) if next.depth > depth => self.select(i + 1),
                        _ => Act::None,
                    };
                }
                let path = row.path.clone();
                self.toggle(&path)
            },
            // ← pliega la carpeta; plegada (o en un fichero), sube a la de arriba.
            NamedKey::ArrowLeft => {
                let Some(i) = cur else { return Act::None };
                let row = &self.rows[i];
                if row.kind == Kind::Dir && self.expanded.contains(&row.path) {
                    let path = row.path.clone();
                    return self.toggle(&path);
                }
                let depth = row.depth;
                match (0..i).rev().find(|&j| self.rows[j].depth < depth) {
                    Some(j) => self.select(j),
                    None => Act::None,
                }
            },
            NamedKey::Enter => {
                // Buscando, sin elegir nada: el primero.
                let i = match cur {
                    Some(i) => i,
                    None if !query.is_empty() => 0,
                    None => return Act::None,
                };
                self.activate(i, false)
            },
            _ => Act::None,
        }
    }

    /// Lo que hace un clic (o ⏎) en la fila `i`: una carpeta se despliega o se pliega; un fichero
    /// se abre (`cmd`: en el Finder).
    fn activate(&mut self, i: usize, cmd: bool) -> Act {
        let Some(row) = self.rows.get(i) else { return Act::None };
        let path = row.path.clone();
        self.selected = Some(path.clone());
        match (row.kind, cmd) {
            (_, true) => Act::Reveal(path),
            (Kind::Dir, false) => self.toggle(&path),
            (Kind::File, false) => Act::Open(path),
            (Kind::Error, false) => Act::Redraw,
        }
    }

    // ───────────────────────── Ratón ─────────────────────────

    fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.body.contains(x, y) || self.row_h <= 0.0 {
            return None;
        }
        let off = y - self.body.y + self.scroll - self.first_y;
        if off < 0.0 {
            return None;
        }
        let i = (off / self.row_h) as usize;
        (i < self.rows.len()).then_some(i)
    }

    pub(super) fn press(&mut self, x: f32, y: f32, cmd: bool) -> Act {
        self.drag = None;
        self.press = None;
        let Some(i) = self.row_at(x, y) else { return Act::Redraw };
        let path = self.rows[i].path.clone();
        self.selected = Some(path.clone());
        self.press = Some(Press { path, icon: self.rows[i].icon(), at: (x, y), cmd });
        Act::Redraw
    }

    /// El botón sigue pulsado sobre una fila (puede acabar en arrastre).
    pub(super) fn holding(&self) -> bool {
        self.press.is_some()
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Olvida la fila pulsada sin hacer nada (no llegó el soltar).
    pub(super) fn cancel_press(&mut self) {
        self.press = None;
        self.drag = None;
    }

    /// El ratón se mueve con el botón pulsado sobre una fila: pasado un poco, se arrastra.
    /// true si hay que repintar.
    pub(super) fn drag_move(&mut self, x: f32, y: f32, scale: f32) -> bool {
        if let Some((_, _, dx, dy)) = self.drag.as_mut() {
            (*dx, *dy) = (x, y);
            return true;
        }
        let Some(p) = &self.press else { return false };
        let (ox, oy) = p.at;
        if (x - ox).hypot(y - oy) < DRAG_SLOP * scale {
            return false;
        }
        self.drag = Some((p.path.clone(), p.icon, x, y));
        self.hover = None;
        true
    }

    /// Se suelta el botón. `inside`: sobre la barra.
    pub(super) fn release(&mut self, inside: bool) -> Act {
        let press = self.press.take();
        if let Some((path, ..)) = self.drag.take() {
            return if inside { Act::Redraw } else { Act::Drop(path) };
        }
        // Por su ruta: las filas pueden haber cambiado mientras (un repaso que llega).
        match press.and_then(|p| Some((self.index_of(&p.path)?, p.cmd))) {
            Some((i, cmd)) => self.activate(i, cmd),
            None => Act::Redraw,
        }
    }

    pub(super) fn mouse_move(&mut self, x: f32, y: f32) -> (bool, CursorIcon) {
        let hit = self.row_at(x, y);
        let changed = hit != self.hover;
        self.hover = hit;
        (changed, if hit.is_some() { CursorIcon::Pointer } else { CursorIcon::Default })
    }

    pub(super) fn leave(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(super) fn wheel(&mut self, dy: f32) -> bool {
        let max = (self.content_h - self.body.h).max(0.0);
        let new = (self.scroll - dy).clamp(0.0, max);
        let moved = (new - self.scroll).abs() >= 0.5;
        self.scroll = new;
        moved
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// Dibuja el árbol en `body`. `focused`: la barra tiene el teclado (la fila elegida se ve en
    /// el color de acento). `open`: el fichero abierto en el visor (se resalta).
    pub(super) fn draw(&mut self, ctx: &mut Ctx, body: Rect, focused: bool, query: &str, open: Option<&Path>) {
        self.body = body;
        if body.w <= 0.0 || body.h <= 0.0 {
            return;
        }
        let query = query.trim();
        self.build(query);
        let Some(root) = self.root.clone() else {
            self.content_h = 0.0;
            smart::center_text(ctx, body, t(S::SideNoFolder), Some(t(S::SideNoFolderDetail)));
            return;
        };
        let theme = ctx.theme;
        let (cw, ch, s) = (ctx.fonts.cell_w, ctx.fonts.cell_h, ctx.scale);
        let (ui, small) = (ctx.fonts.cell(font::UI), ctx.fonts.cell(font::UI | font::SMALL));
        let searching = !query.is_empty();
        self.row_h = (ui.h * 1.6).round();
        // Arriba, la carpeta (y la rama): como las cabeceras de grupo de las otras listas.
        let head_h = if searching { (ch * 0.3).round() } else { (small.h + ch * 0.95).round() };
        self.first_y = head_h;
        self.content_h = head_h + self.rows.len() as f32 * self.row_h + (ch * 0.6).round();
        if self.selected.as_deref().is_some_and(|p| self.index_of(p).is_none()) {
            self.selected = None;
        }
        self.settle_scroll();

        let pad = (cw * 1.5).round();
        let inset = (cw * 0.6).round();
        let right = body.x + body.w - pad;
        let prev_clip = ctx.frame.intersect_clip([body.x, body.y, body.w, body.h]);

        if !searching {
            let y = (body.y - self.scroll).round();
            if y + head_h > body.y {
                let ty = (y + head_h - small.h - ch * 0.35).round();
                let mut end = right;
                if let Some(branch) = self.git.as_ref().map(|g| g.branch.as_str()).filter(|b| !b.is_empty()) {
                    let bw = ctx.text_width_in(branch, font::UI | font::SMALL);
                    let isz = (small.h * 0.8).round();
                    let room = right - body.x - pad - 8.0 * cw;
                    if bw + isz < room {
                        let bx = (right - bw).round();
                        ctx.text(L_TERM, bx, ty, branch, theme.muted, font::UI | font::SMALL);
                        if let Some(g) = ctx.renderer.icon(Icon::Branch, isz as u32) {
                            let iy = (ty + (small.h - isz) / 2.0).round();
                            ctx.frame.glyph(L_TERM, &g, (bx - isz - cw * 0.4).round(), iy, theme.muted);
                        }
                        end = bx - isz - cw * 1.4;
                    }
                }
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
                let name = ctx.fit(&name, end - body.x - pad, font::UI | font::SMALL);
                ctx.text(L_TERM, body.x + pad, ty, &name, theme.muted, font::UI | font::SMALL);
            }
        }

        // Nada que enseñar: lo dice en el sitio de las filas.
        let empty = match (searching, self.rows.is_empty()) {
            (true, true) if self.files.is_none() => Some(t(S::SideFilesLoading)),
            (true, true) => Some(t(S::SideNoFileMatches)),
            (false, true) => Some(match self.dirs.get(&root) {
                Some(Err(_)) => t(S::SideFolderError),
                _ => t(S::SideEmptyFolder),
            }),
            _ => None,
        };
        if let Some(msg) = empty {
            let r = Rect::new(body.x, body.y + head_h, body.w, (body.h - head_h).max(ch * 3.0));
            smart::center_text(ctx, Rect::new(r.x, r.y, r.w, (r.h * 0.6).round()), msg, None);
            ctx.frame.set_clip(prev_clip);
            return;
        }

        let row_h = self.row_h;
        let indent = (ui.h * 0.95).round();
        let chev = (ui.h * 0.62).round();
        let isz = (ui.h * 0.95).round();
        let gap = (cw * 0.7).round();
        let base = body.x + inset + (cw * 0.45).round();
        let small_dy = (ui.baseline - small.baseline).round();
        let modified = theme.ansi[3];
        let first = ((self.scroll - head_h) / row_h).floor().max(0.0) as usize;
        let last = (((self.scroll - head_h + body.h) / row_h).ceil().max(0.0) as usize + 1).min(self.rows.len());
        for i in first..last {
            let row = &self.rows[i];
            let y = (body.y + head_h + i as f32 * row_h - self.scroll).round();
            let selected = self.selected.as_deref() == Some(row.path.as_path());
            let is_open = open == Some(row.path.as_path());
            let hovered = self.hover == Some(i) && self.drag.is_none();
            let glow = match (selected, focused) {
                (true, true) => Some((theme.accent, 0.13)),
                _ if selected || hovered || is_open => Some((theme.fg, if is_open && !hovered { 0.07 } else { 0.05 })),
                _ => None,
            };
            if let Some((c, a)) = glow {
                let r = Rect::new(body.x + inset, y, body.w - 2.0 * inset, row_h);
                ctx.rounded(L_TERM, r, (6.0 * s).round(), c.alpha(a));
            }
            let mid = y + row_h / 2.0;
            let x0 = base + if searching { 0.0 } else { row.depth as f32 * indent };
            let rel = self.rel(&row.path);
            let name = row.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let git = self.git.as_ref();
            let ignored = name == ".git" || git.is_some_and(|g| g.ignored(&rel));
            let mark = if row.kind == Kind::File { git.and_then(|g| g.mark(&rel)) } else { None };
            let dirty = row.kind == Kind::Dir && !ignored && git.is_some_and(|g| g.dirty(&rel));
            let mark_color = mark.map(|m| status_color(m, theme.success, modified, theme.accent));

            // La flecha (en las carpetas) y el icono. Buscando no hay flechas, pero el icono y el
            // nombre siguen en su columna (el nombre, en la de lo buscado).
            let ix = x0 + chev + (cw * 0.25).round();
            if row.kind == Kind::Dir && !searching {
                let icon = if self.expanded.contains(&row.path) { Icon::ChevronDown } else { Icon::ChevronRight };
                if let Some(g) = ctx.renderer.icon(icon, chev as u32) {
                    ctx.frame.glyph(L_TERM, &g, x0.round(), (mid - chev / 2.0).round(), theme.muted);
                }
            }
            let iy = (mid - isz / 2.0).round();
            let dim = if ignored { 0.5 } else { 1.0 };
            if row.kind != Kind::Error {
                row.icon().draw(ctx, L_TERM, ix.round(), iy, isz, dim);
            }

            // A la derecha, lo que dice git: la letra del cambio o, en una carpeta, un punto.
            let mut text_end = right;
            if let (Some(m), Some(c)) = (mark, mark_color) {
                let letter = m.letter();
                let lw = ctx.text_width_in(letter, font::UI | font::SMALL);
                let lx = (right - lw).round();
                ctx.text(L_TERM, lx, (mid - ui.h / 2.0).round() + small_dy, letter, c, font::UI | font::SMALL);
                text_end = lx - cw;
            } else if dirty {
                let d = (ui.h * 0.3).round();
                let (dx, dy) = ((right - d).round(), (mid - d / 2.0).round());
                ctx.rounded(L_TERM, Rect::new(dx, dy, d, d), d / 2.0, modified.mix(theme.muted, 0.35));
                text_end = dx - cw;
            }

            let tx = (ix + isz + gap).round();
            let ty = (mid - ui.h / 2.0).round();
            if row.kind == Kind::Error {
                let msg = ctx.fit(t(S::SideFolderError), text_end - x0, font::UI | font::SMALL);
                ctx.text(L_TERM, x0.round(), ty + small_dy, &msg, theme.muted, font::UI | font::SMALL);
                continue;
            }
            let color = if let Some(c) = mark_color {
                c
            } else if ignored {
                theme.muted.alpha(0.75)
            } else {
                theme.fg
            };
            let shown = ctx.fit(&name, (text_end - tx).max(cw), font::UI);
            let after = ctx.text(L_TERM, tx, ty, &shown, color, font::UI);
            // Buscando: la carpeta donde está, detrás y apagada.
            if searching {
                if let Some(dir) = rel.rsplit_once('/').map(|(d, _)| d) {
                    let dx = (after + cw * 0.8).round();
                    if text_end - dx > 3.0 * cw {
                        let dir = ctx.fit_tail(dir, text_end - dx, font::UI | font::SMALL);
                        ctx.text(L_TERM, dx, ty + small_dy, &dir, theme.muted, font::UI | font::SMALL);
                    }
                }
            }
        }
        ctx.frame.set_clip(prev_clip);
    }

    /// Lo que se arrastra, junto al ratón: su icono y su nombre en una pastilla.
    pub(super) fn draw_drag(&self, ctx: &mut Ctx, bg: Color) {
        let Some((path, icon, x, y)) = &self.drag else { return };
        let theme = ctx.theme;
        let (cw, s) = (ctx.fonts.cell_w, ctx.scale);
        let ui = ctx.fonts.cell(font::UI);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = ctx.fit(&name, 30.0 * cw, font::UI);
        let isz = (ui.h * 0.95).round();
        let pad = (cw * 0.9).round();
        let h = (ui.h * 1.8).round();
        let w = (pad + isz + cw * 0.6 + ctx.text_width_in(&name, font::UI) + pad).round();
        let r = Rect::new((x + 10.0 * s).round(), (y + 6.0 * s).round(), w, h);
        let line = (s * 0.5).round().max(1.0);
        ctx.rounded(L_TOP, r, (7.0 * s).round(), bg.mix(theme.fg, 0.25));
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(L_TOP, inner, (7.0 * s).round() - line, bg.mix(theme.fg, 0.1));
        let mid = r.y + h / 2.0;
        let (ix, iy) = (r.x + pad, (mid - isz / 2.0).round());
        icon.draw(ctx, L_TOP, ix, iy, isz, 1.0);
        ctx.text(L_TOP, (ix + isz + cw * 0.6).round(), (mid - ui.h / 2.0).round(), &name, theme.fg, font::UI);
    }

    /// Coloca el desplazamiento para que se vea la fila elegida y lo limita al contenido.
    fn settle_scroll(&mut self) {
        let max = (self.content_h - self.body.h).max(0.0);
        if std::mem::take(&mut self.reveal) {
            if let Some(i) = self.selected.as_deref().and_then(|p| self.index_of(p)) {
                let top = self.first_y + i as f32 * self.row_h;
                if top < self.scroll {
                    self.scroll = top;
                } else if top + self.row_h > self.scroll + self.body.h {
                    self.scroll = top + self.row_h - self.body.h;
                }
            }
        }
        self.scroll = self.scroll.clamp(0.0, max);
    }
}

/// Las filas de lo que hay en `dir` y, dentro de cada carpeta desplegada, lo suyo.
fn push_children(
    rows: &mut Vec<Row>,
    dirs: &HashMap<PathBuf, Result<Vec<Entry>, String>>,
    expanded: &HashSet<PathBuf>,
    dir: &Path,
    depth: u16,
) {
    match dirs.get(dir) {
        Some(Ok(list)) => {
            for e in list {
                let path = dir.join(&e.name);
                let open = e.dir && expanded.contains(&path);
                rows.push(Row::new(path.clone(), depth, if e.dir { Kind::Dir } else { Kind::File }));
                if open {
                    push_children(rows, dirs, expanded, &path, depth + 1);
                }
            }
        },
        Some(Err(_)) if depth > 0 => rows.push(Row::new(dir.join(""), depth, Kind::Error)),
        _ => {},
    }
}

/// El color de cada cambio, como en el panel de cambios.
fn status_color(st: Status, add: Color, modified: Color, accent: Color) -> Color {
    match st {
        Status::Added | Status::Untracked => add,
        Status::Renamed => accent,
        Status::Modified | Status::Deleted => modified,
    }
}

/// En el arrastre se conserva el icono de la fila, aunque se recorte el nombre.
#[derive(Clone, Copy)]
struct EntryIcon {
    folder: bool,
    symbol: Option<Symbol>,
}

impl EntryIcon {
    fn draw(self, ctx: &mut Ctx, layer: usize, x: f32, y: f32, size: f32, alpha: f32) {
        let outline = match (self.folder, self.symbol) {
            (true, Some(_)) => Some(Icon::FolderBadge),
            (true, None) => Some(Icon::Folder),
            (false, None) => Some(Icon::File),
            (false, Some(_)) => None,
        };
        if let Some(g) = outline.and_then(|i| ctx.renderer.icon(i, size as u32)) {
            ctx.frame.glyph(layer, &g, x, y, ctx.theme.muted.alpha(alpha));
        }
        let Some(symbol) = self.symbol else { return };
        let sz = (size * if self.folder { 0.58 } else { 0.82 }).round();
        let off = if self.folder { size - sz + (size * 0.05).round() } else { ((size - sz) / 2.0).round() };
        let (ink, own) = ctx.renderer.file_logo(symbol, ctx.theme.dark, sz as u32);
        for g in [ink, own].into_iter().flatten() {
            ctx.frame.glyph(layer, &g, x + off, y + off, ctx.theme.fg.alpha(alpha));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_at(root: &Path) -> Tree {
        let mut t = Tree::default();
        t.sync(Some(root), false, Instant::now());
        t
    }

    #[test]
    fn search_and_drag_keep_the_same_icon_for_long_names() {
        let root = PathBuf::from("/project");
        let name = "src/a-very-long-name-that-does-not-fit-in-the-drag-label.test.tsx";
        let mut t =
            Tree { root: Some(root.clone()), files: Some((vec![name.into()], Instant::now())), ..Tree::default() };
        t.build("tsx");
        let symbol = fileicons::of(&root.join(name), false);
        assert!(symbol.is_some());
        assert_eq!(t.rows[0].icon().symbol, symbol);
        t.body = Rect::new(0.0, 0.0, 200.0, 100.0);
        t.row_h = 24.0;
        t.press(12.0, 12.0, false);
        assert!(t.drag_move(80.0, 12.0, 1.0));
        assert_eq!(t.drag.as_ref().unwrap().1.symbol, symbol);
    }

    #[test]
    fn expanding_shows_children_and_left_goes_up() {
        let tmp = std::env::temp_dir().join(format!("midterm-tree-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src/inner")).unwrap();
        std::fs::write(tmp.join("src/main.rs"), "").unwrap();
        std::fs::write(tmp.join("README.md"), "").unwrap();
        let mut t = tree_at(&tmp);
        t.build("");
        let names = |t: &Tree| -> Vec<String> { t.rows.iter().map(|r| t.rel(&r.path)).collect() };
        assert_eq!(names(&t), ["src", "README.md"]);
        assert!(matches!(t.toggle(&tmp.join("src")), Act::Sync));
        t.build("");
        assert_eq!(names(&t), ["src", "src/inner", "src/main.rs", "README.md"]);
        assert_eq!(t.rows[2].depth, 1);
        // Se recuerda al volver al proyecto.
        t.sync(Some(&std::env::temp_dir()), false, Instant::now());
        t.sync(Some(&tmp), false, Instant::now());
        t.build("");
        assert_eq!(names(&t).len(), 4);
        t.fold_all();
        t.build("");
        assert_eq!(names(&t), ["src", "README.md"]);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_pending_refresh_is_repeated_once_it_returns() {
        let tmp = std::env::temp_dir();
        let now = Instant::now();
        let mut t = Tree::default();
        let Some(Job::Refresh { gen, .. }) = t.sync(Some(&tmp), false, now) else { panic!("sin trabajo") };
        assert!(t.sync(None, true, now).is_none());
        let snap = filetree::Snapshot {
            gen,
            root: filetree::project_root(&tmp),
            dirs: vec![],
            git: None,
            took: Duration::ZERO,
        };
        let (_, again) = t.loaded(Loaded::Refresh(Box::new(snap)), now);
        assert!(matches!(again, Some(Job::Refresh { .. })));
    }
}
