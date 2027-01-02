//! In-window right-click context menu for terminal panes, space tabs, and file tree entries.
//! Rendered on `L_TOP` with native-style elevation, keyboard navigation, and hover highlights.

use std::path::PathBuf;

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::layout::Rect;
use crate::palette::Action;
use crate::renderer::L_TOP;

#[derive(Clone, Debug)]
pub enum MenuCmd {
    /// One of the app's actions, on the focused pane or the active tab.
    Do(Action),
    Copy,
    Paste,
    OpenFolder(PathBuf),
    ExportOutput(usize),
    /// Tabs go by `Tab::uid`: their order may change while the menu is open.
    RenameSpace(u64),
    DuplicateSpace(u64),
    CloseOtherSpaces(u64),
    TreeOpen(PathBuf),
    TreeReveal(PathBuf),
    TreeCopyPath(PathBuf),
    TreeNewFile(PathBuf),
    TreeNewFolder(PathBuf),
    TreeRename(PathBuf),
    TreeDelete(PathBuf),
}

#[derive(Clone, Debug)]
pub enum MenuItem {
    Action { label: String, hint: String, enabled: bool, cmd: MenuCmd },
    Separator,
}

pub enum Intent {
    None,
    Redraw,
    Close,
    Run(MenuCmd),
}

pub struct ContextMenu {
    anchor: (f32, f32),
    items: Vec<MenuItem>,
    hover: Option<usize>,
    rect: Rect,
    row_rects: Vec<(usize, Rect)>,
}

impl ContextMenu {
    pub fn new(anchor: (f32, f32), items: Vec<MenuItem>) -> Self {
        Self { anchor, items, hover: None, rect: Rect::default(), row_rects: Vec::new() }
    }

    pub fn hovered(&self) -> bool {
        self.hover.is_some()
    }

    pub fn key(&mut self, ev: &KeyEvent) -> Intent {
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => Intent::Close,
            Key::Named(NamedKey::ArrowDown) => {
                self.step(1);
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowUp) => {
                self.step(-1);
                Intent::Redraw
            },
            Key::Named(NamedKey::Enter) => {
                if let Some(i) = self.hover {
                    if let Some(MenuItem::Action { enabled: true, cmd, .. }) = self.items.get(i) {
                        return Intent::Run(cmd.clone());
                    }
                }
                Intent::Close
            },
            _ => Intent::None,
        }
    }

    fn step(&mut self, dir: i32) {
        let actionable: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| matches!(it, MenuItem::Action { enabled: true, .. }).then_some(i))
            .collect();
        if actionable.is_empty() {
            return;
        }
        let pos = self.hover.and_then(|h| actionable.iter().position(|&i| i == h));
        let next = match pos {
            Some(p) => ((p as i32 + dir).rem_euclid(actionable.len() as i32)) as usize,
            None if dir < 0 => actionable.len() - 1,
            None => 0,
        };
        self.hover = Some(actionable[next]);
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        let next =
            self.row_rects.iter().find(|(_, r)| r.contains(x, y)).and_then(|&(i, _)| {
                matches!(self.items.get(i), Some(MenuItem::Action { enabled: true, .. })).then_some(i)
            });
        if next != self.hover {
            self.hover = next;
            true
        } else {
            false
        }
    }

    pub fn click(&self, x: f32, y: f32) -> Intent {
        if let Some(&(i, _)) = self.row_rects.iter().find(|(_, r)| r.contains(x, y)) {
            if let Some(MenuItem::Action { enabled: true, cmd, .. }) = self.items.get(i) {
                return Intent::Run(cmd.clone());
            }
            return Intent::None;
        }
        Intent::Close
    }

    pub fn draw(&mut self, ctx: &mut Ctx, win_w: f32, win_h: f32) {
        const UI: u8 = font::UI;
        const SMALL: u8 = font::UI | font::SMALL;
        let theme = ctx.theme;
        let sc = ctx.scale;
        let ui = ctx.fonts.cell(UI);

        let pad_x = (12.0 * sc).round();
        let pad_y = (5.0 * sc).round();
        let row_h = (ui.h * 1.65).round();
        let sep_h = (9.0 * sc).round();

        let mut max_w = (190.0 * sc).round();
        let mut total_h = pad_y * 2.0;
        for it in &self.items {
            match it {
                MenuItem::Action { label, hint, .. } => {
                    let lw = ctx.text_width_in(label, UI);
                    let hw = if hint.is_empty() { 0.0 } else { ctx.text_width_in(hint, SMALL) + 18.0 * sc };
                    max_w = max_w.max((lw + hw + pad_x * 2.0 + 8.0 * sc).round());
                    total_h += row_h;
                },
                MenuItem::Separator => total_h += sep_h,
            }
        }
        let w = max_w.min((win_w - 16.0 * sc).max(120.0 * sc));
        let x = self.anchor.0.min(win_w - w - 8.0 * sc).max(8.0 * sc).round();
        let y = self.anchor.1.min(win_h - total_h - 8.0 * sc).max(8.0 * sc).round();
        let rect = Rect::new(x, y, w, total_h);
        self.rect = rect;
        self.row_rects.clear();

        let line = sc.round().max(1.0);
        let radius = (8.0 * sc).round();
        let shadow = if theme.dark { 0.34 } else { 0.14 };
        for (i, a) in [(3.0, 0.25), (2.0, 0.45), (1.0, 0.7)] {
            let e = (i * 2.0 * sc).round();
            ctx.rounded(
                L_TOP,
                Rect::new(x - e, y - e + 2.0 * sc, w + 2.0 * e, total_h + 2.0 * e),
                radius + e,
                Color([0.0, 0.0, 0.0, shadow * a / 3.0]),
            );
        }
        let bg = if theme.dark { theme.bg.mix(theme.fg, 0.07) } else { theme.bg };
        ctx.rounded(L_TOP, rect, radius, theme.border);
        ctx.rounded(
            L_TOP,
            Rect::new(x + line, y + line, w - 2.0 * line, total_h - 2.0 * line),
            radius - line,
            Color([bg.0[0], bg.0[1], bg.0[2], 1.0]),
        );

        let mut cy = y + pad_y;
        let inset = (4.0 * sc).round();
        for (idx, it) in self.items.iter().enumerate() {
            match it {
                MenuItem::Separator => {
                    let sy = (cy + sep_h / 2.0).round();
                    ctx.frame.rect(L_TOP, x + pad_x, sy, w - 2.0 * pad_x, line, theme.border);
                    cy += sep_h;
                },
                MenuItem::Action { label, hint, enabled, .. } => {
                    let rr = Rect::new(x + inset, cy, w - 2.0 * inset, row_h);
                    self.row_rects.push((idx, rr));
                    if *enabled && self.hover == Some(idx) {
                        ctx.rounded(
                            L_TOP,
                            rr,
                            (5.0 * sc).round(),
                            theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 }),
                        );
                    }
                    let fg = if !enabled {
                        theme.muted.alpha(0.45)
                    } else if self.hover == Some(idx) {
                        theme.fg
                    } else {
                        theme.fg.alpha(0.92)
                    };
                    let ty = cy + (row_h - ui.h) / 2.0;
                    ctx.text(L_TOP, x + pad_x, ty, label, fg, UI);
                    if !hint.is_empty() {
                        let hw = ctx.text_width_in(hint, SMALL);
                        let sm = ctx.fonts.cell(SMALL);
                        let hty = cy + (row_h - sm.h) / 2.0;
                        ctx.text(L_TOP, x + w - pad_x - hw, hty, hint, theme.muted, SMALL);
                    }
                    cy += row_h;
                },
            }
        }
    }
}
