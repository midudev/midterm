//! Reusable single-line text input dialog rendered on `L_TOP`.
//! Used for renaming spaces, saving layouts, creating git worktrees, file CRUD, and git commits.

use std::path::PathBuf;

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{t, S};
use crate::layout::Rect;
use crate::renderer::L_TOP;

#[derive(Clone, Debug)]
pub enum InputPurpose {
    /// By `Tab::uid`.
    RenameSpace(u64),
    SaveLayout,
    NewWorktree(PathBuf),
    GitCommit(PathBuf),
    TreeNewFile(PathBuf),
    TreeNewFolder(PathBuf),
    TreeRename(PathBuf),
}

pub enum Intent {
    None,
    Redraw,
    Cancel,
    Submit(InputPurpose, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Cancel,
    Ok,
}

pub struct InputDialog {
    pub title: String,
    pub placeholder: String,
    pub value: String,
    pub purpose: InputPurpose,
    pub hover: Option<Button>,
    cancel_rect: Rect,
    ok_rect: Rect,
    card_rect: Rect,
}

impl InputDialog {
    pub fn new(title: String, placeholder: String, initial: String, purpose: InputPurpose) -> Self {
        Self {
            title,
            placeholder,
            value: initial,
            purpose,
            hover: None,
            cancel_rect: Rect::default(),
            ok_rect: Rect::default(),
            card_rect: Rect::default(),
        }
    }

    pub fn type_text(&mut self, text: &str) {
        let clean = crate::input::one_line(text);
        if !clean.is_empty() {
            self.value.push_str(&clean);
        }
    }

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => Intent::Cancel,
            Key::Named(NamedKey::Enter) => Intent::Submit(self.purpose.clone(), self.value.trim().to_string()),
            Key::Named(NamedKey::Backspace) => {
                if mods.super_key() || mods.alt_key() {
                    self.value.clear();
                } else {
                    self.value.pop();
                }
                Intent::Redraw
            },
            _ if mods.control_key() || mods.super_key() => Intent::None,
            _ => match ev.text.as_deref() {
                Some(s) if !s.is_empty() && !s.chars().any(char::is_control) => {
                    self.value.push_str(s);
                    Intent::Redraw
                },
                _ => Intent::None,
            },
        }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        let h = if self.ok_rect.contains(x, y) {
            Some(Button::Ok)
        } else if self.cancel_rect.contains(x, y) {
            Some(Button::Cancel)
        } else {
            None
        };
        if h != self.hover {
            self.hover = h;
            true
        } else {
            false
        }
    }

    pub fn click(&self, x: f32, y: f32) -> Intent {
        if self.ok_rect.contains(x, y) {
            Intent::Submit(self.purpose.clone(), self.value.trim().to_string())
        } else if self.cancel_rect.contains(x, y) || !self.card_rect.contains(x, y) {
            Intent::Cancel
        } else {
            Intent::None
        }
    }

    pub fn draw(&mut self, ctx: &mut Ctx, win_w: f32, win_h: f32) {
        const UI: u8 = font::UI;
        const BOLD: u8 = font::UI | font::BOLD;
        let theme = ctx.theme;
        let sc = ctx.scale;
        let ui = ctx.fonts.cell(UI);

        ctx.frame.rect(L_TOP, 0.0, 0.0, win_w, win_h, Color([0.0, 0.0, 0.0, if theme.dark { 0.45 } else { 0.22 }]));

        let w = (440.0 * sc).min(win_w - 32.0 * sc).max(240.0 * sc).round();
        let pad = (18.0 * sc).round();
        let field_h = (ui.h * 2.0).round();
        let btn_h = (30.0 * sc).round();
        let h = (pad * 2.0 + ui.h * 1.6 + field_h + btn_h + 24.0 * sc).round();
        let x = ((win_w - w) / 2.0).round();
        let y = ((win_h - h) / 2.0).round();
        let card = Rect::new(x, y, w, h);
        self.card_rect = card;

        let line = sc.round().max(1.0);
        let radius = (10.0 * sc).round();
        let bg = if theme.dark { theme.bg.mix(theme.fg, 0.06) } else { theme.bg };
        ctx.rounded(L_TOP, card, radius, theme.border);
        ctx.rounded(
            L_TOP,
            Rect::new(x + line, y + line, w - 2.0 * line, h - 2.0 * line),
            radius - line,
            Color([bg.0[0], bg.0[1], bg.0[2], 1.0]),
        );

        let max_chars = ((w - 2.0 * pad) / (ctx.fonts.cell_w * 0.9)).floor().max(8.0) as usize;
        let title_str = truncate(&self.title, max_chars);
        ctx.text(L_TOP, x + pad, y + pad, &title_str, theme.fg, BOLD);

        // Text input box.
        let fy = (y + pad + ui.h * 1.65).round();
        let field = Rect::new(x + pad, fy, w - 2.0 * pad, field_h);
        ctx.rounded(L_TOP, field, (6.0 * sc).round(), theme.accent.alpha(0.65));
        ctx.rounded(
            L_TOP,
            Rect::new(field.x + line, field.y + line, field.w - 2.0 * line, field.h - 2.0 * line),
            (6.0 * sc).round() - line,
            theme.bg,
        );
        let fty = fy + (field_h - ui.h) / 2.0;
        let ftx = field.x + (10.0 * sc).round();
        if self.value.is_empty() {
            let ph = truncate(&self.placeholder, max_chars);
            ctx.text(L_TOP, ftx, fty, &ph, theme.muted.alpha(0.7), UI);
            ctx.frame.rect(L_TOP, ftx, fy + (6.0 * sc).round(), (1.5 * sc).max(1.0), field_h - 12.0 * sc, theme.accent);
        } else {
            // The end, where the cursor is.
            let shown = ctx.tail(&self.value, field.w - 24.0 * sc, UI);
            ctx.text(L_TOP, ftx, fty, shown, theme.fg, UI);
            let tw = ctx.text_width_in(shown, UI);
            ctx.frame.rect(
                L_TOP,
                ftx + tw + sc,
                fy + (6.0 * sc).round(),
                (1.5 * sc).max(1.0),
                field_h - 12.0 * sc,
                theme.accent,
            );
        }

        let cancel_label = t(S::ConfirmCancel);
        let ok_label = t(S::InputConfirm);
        let ok_w = (ctx.text_width_in(ok_label, BOLD) + 28.0 * sc).max(88.0 * sc).round();
        let cancel_w = (ctx.text_width_in(cancel_label, UI) + 24.0 * sc).max(76.0 * sc).round();
        let by = (y + h - pad - btn_h).round();
        let ok_rect = Rect::new(x + w - pad - ok_w, by, ok_w, btn_h);
        let cancel_rect = Rect::new(ok_rect.x - 8.0 * sc - cancel_w, by, cancel_w, btn_h);
        self.ok_rect = ok_rect;
        self.cancel_rect = cancel_rect;

        let r_btn = (6.0 * sc).round();
        let cancel_bg =
            if self.hover == Some(Button::Cancel) { theme.chrome_hover } else { theme.bg.mix(theme.fg, 0.08) };
        ctx.rounded(L_TOP, cancel_rect, r_btn, cancel_bg);
        let ty = by + (btn_h - ui.h) / 2.0;
        let cx = cancel_rect.x + (cancel_rect.w - ctx.text_width_in(cancel_label, UI)) / 2.0;
        ctx.text(L_TOP, cx, ty, cancel_label, theme.fg, UI);

        let ok_bg = if self.hover == Some(Button::Ok) { theme.accent.mix(theme.fg, 0.12) } else { theme.accent };
        ctx.rounded(L_TOP, ok_rect, r_btn, ok_bg);
        let ox = ok_rect.x + (ok_rect.w - ctx.text_width_in(ok_label, BOLD)) / 2.0;
        ctx.text(L_TOP, ox, ty, ok_label, Color::rgb(255, 255, 255), BOLD);
    }
}
