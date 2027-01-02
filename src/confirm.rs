//! In-window confirmation dialog used for multiline paste warnings and close confirmations.
//! Drawn on `L_TOP` with centered card styling matching Preferences and WhatsNew.

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::config::Color;
use crate::draw::{truncate, Ctx};
use crate::font;
use crate::i18n::{t, S};
use crate::layout::Rect;
use crate::renderer::L_TOP;

/// What to do if the user accepts. It names its target: while the dialog is open, a program may
/// exit and the focus or the order of the tabs change.
#[derive(Clone, Debug)]
pub enum PendingAction {
    Paste {
        pane: usize,
        text: String,
    },
    ClosePane(usize),
    /// By `Tab::uid`.
    CloseTab(u64),
    CloseOtherTabs(u64),
    Quit,
    Git(std::path::PathBuf, crate::gitrun::Op),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Cancel,
    Confirm,
}

pub enum Intent {
    None,
    Cancel,
    Confirm(PendingAction),
}

pub struct ConfirmDialog {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub destructive: bool,
    pub action: PendingAction,
    pub hover: Option<Button>,
    cancel_rect: Rect,
    confirm_rect: Rect,
    card_rect: Rect,
}

impl ConfirmDialog {
    pub fn new(title: String, body: String, confirm_label: String, destructive: bool, action: PendingAction) -> Self {
        Self {
            title,
            body,
            confirm_label,
            destructive,
            action,
            hover: None,
            cancel_rect: Rect::default(),
            confirm_rect: Rect::default(),
            card_rect: Rect::default(),
        }
    }

    pub fn key(&self, ev: &KeyEvent) -> Intent {
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => Intent::Cancel,
            Key::Named(NamedKey::Enter) => Intent::Confirm(self.action.clone()),
            _ => Intent::None,
        }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        let h = if self.confirm_rect.contains(x, y) {
            Some(Button::Confirm)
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
        if self.confirm_rect.contains(x, y) {
            Intent::Confirm(self.action.clone())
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

        // Dim backdrop.
        ctx.frame.rect(L_TOP, 0.0, 0.0, win_w, win_h, Color([0.0, 0.0, 0.0, if theme.dark { 0.45 } else { 0.22 }]));

        let w = (420.0 * sc).min(win_w - 32.0 * sc).max(220.0 * sc).round();
        let pad = (18.0 * sc).round();
        let btn_h = (30.0 * sc).round();
        let h = (pad * 2.0 + ui.h * 3.4 + btn_h + 18.0 * sc).round();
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

        let body_str = truncate(&self.body, max_chars + 8);
        ctx.text(L_TOP, x + pad, y + pad + ui.h * 1.45, &body_str, theme.muted, UI);

        let cancel_label = t(S::ConfirmCancel);
        let confirm_w = (ctx.text_width_in(&self.confirm_label, BOLD) + 26.0 * sc).max(88.0 * sc).round();
        let cancel_w = (ctx.text_width_in(cancel_label, UI) + 24.0 * sc).max(76.0 * sc).round();
        let by = (y + h - pad - btn_h).round();
        let confirm_rect = Rect::new(x + w - pad - confirm_w, by, confirm_w, btn_h);
        let cancel_rect = Rect::new(confirm_rect.x - 8.0 * sc - cancel_w, by, cancel_w, btn_h);
        self.confirm_rect = confirm_rect;
        self.cancel_rect = cancel_rect;

        let r_btn = (6.0 * sc).round();
        let cancel_bg =
            if self.hover == Some(Button::Cancel) { theme.chrome_hover } else { theme.bg.mix(theme.fg, 0.08) };
        ctx.rounded(L_TOP, cancel_rect, r_btn, cancel_bg);
        let cx = cancel_rect.x + (cancel_rect.w - ctx.text_width_in(cancel_label, UI)) / 2.0;
        let ty = by + (btn_h - ui.h) / 2.0;
        ctx.text(L_TOP, cx, ty, cancel_label, theme.fg, UI);

        let base_accent = if self.destructive { theme.error } else { theme.accent };
        let confirm_bg =
            if self.hover == Some(Button::Confirm) { base_accent.mix(theme.fg, 0.12) } else { base_accent };
        ctx.rounded(L_TOP, confirm_rect, r_btn, confirm_bg);
        let fx = confirm_rect.x + (confirm_rect.w - ctx.text_width_in(&self.confirm_label, BOLD)) / 2.0;
        ctx.text(L_TOP, fx, ty, &self.confirm_label, Color::rgb(255, 255, 255), BOLD);
    }
}
