//! Cola de prompts por panel: permite encolar hasta 3 mensajes mientras un agente trabaja sin
//! interrumpirlo. Cuando `OSC 7501` avisa de que terminó el turno (y no espera un permiso),
//! midterm envía automáticamente el siguiente mensaje de la cola.

use std::collections::{HashMap, VecDeque};

use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::agents::Agent;
use crate::config::Color;
use crate::draw::Ctx;
use crate::font;
use crate::i18n::{t, tf, S};
use crate::layout::Rect;
use crate::renderer::{L_PANE_UI, L_TOP};

/// Máximo de prompts encolados por panel.
pub const MAX_QUEUED: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Intent {
    None,
    Redraw,
    Close,
    /// Se acaba de añadir un mensaje a la cola del panel `usize`.
    Enqueued(usize),
}

struct Composer {
    pane: usize,
    text: String,
    cursor: usize,
}

#[derive(Clone, Copy)]
enum HitAction {
    Remove(usize, usize),
    OpenComposer(usize),
}

struct Hit {
    rect: Rect,
    action: HitAction,
}

struct Prompt {
    text: String,
    remote: bool,
}

#[derive(Default)]
pub struct PromptQueue {
    items: HashMap<usize, VecDeque<Prompt>>,
    composer: Option<Composer>,
    hits: Vec<Hit>,
}

impl PromptQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_editing(&self) -> bool {
        self.composer.is_some()
    }

    pub fn editing_pane(&self) -> Option<usize> {
        self.composer.as_ref().map(|c| c.pane)
    }

    pub fn len(&self, pane: usize) -> usize {
        self.items.get(&pane).map_or(0, VecDeque::len)
    }

    pub fn has_ui(&self, pane: usize) -> bool {
        self.len(pane) > 0 || self.editing_pane() == Some(pane)
    }

    /// Abre el compositor en el pie del panel `pane`.
    pub fn open(&mut self, pane: usize) {
        if let Some(c) = &mut self.composer {
            if c.pane == pane {
                return;
            }
        }
        self.composer = Some(Composer { pane, text: String::new(), cursor: 0 });
    }

    /// Añade un prompt a la cola del panel si no está llena ni vacío.
    pub fn push(&mut self, pane: usize, msg: String) -> bool {
        self.enqueue(pane, msg, false)
    }

    pub fn push_remote(&mut self, pane: usize, msg: String) -> bool {
        self.enqueue(pane, msg, true)
    }

    /// Una revocación cancela los mensajes pendientes del móvil, sin perder los del escritorio.
    pub fn revoke_remote(&mut self) {
        self.items.retain(|_, q| {
            q.retain(|msg| !msg.remote);
            !q.is_empty()
        });
    }

    fn enqueue(&mut self, pane: usize, msg: String, remote: bool) -> bool {
        let trimmed = msg.trim().to_owned();
        if trimmed.is_empty() {
            return false;
        }
        let q = self.items.entry(pane).or_default();
        if q.len() >= MAX_QUEUED {
            return false;
        }
        q.push_back(Prompt { text: trimmed, remote });
        true
    }

    /// El prompt que toca enviar al terminar un turno, sin sacarlo de la cola. Solo con un agente
    /// reconocido por su proceso: el aviso de fin de turno es texto que puede escribir cualquiera (un
    /// `cat`, una web con `curl`), y en una shell, un `ssh` o un REPL el mensaje y su Enter serían una
    /// orden. Si no lo hay, la cola espera, a la vista en el pie del panel.
    pub fn after_turn(&self, pane: usize, ok: bool, agent: Option<Agent>, waiting: bool) -> Option<&str> {
        if !ok || waiting || agent.is_none() {
            return None;
        }
        self.peek(pane)
    }

    /// El siguiente prompt de la cola del panel, sin sacarlo.
    fn peek(&self, pane: usize) -> Option<&str> {
        self.items.get(&pane)?.front().map(|msg| msg.text.as_str())
    }

    /// Saca el siguiente prompt de la cola del panel (orden FIFO).
    pub fn pop_next(&mut self, pane: usize) -> Option<String> {
        let q = self.items.get_mut(&pane)?;
        let next = q.pop_front();
        if q.is_empty() {
            self.items.remove(&pane);
        }
        next.map(|msg| msg.text)
    }

    pub fn remove(&mut self, pane: usize, index: usize) {
        if let Some(q) = self.items.get_mut(&pane) {
            if index < q.len() {
                q.remove(index);
            }
            if q.is_empty() {
                self.items.remove(&pane);
            }
        }
    }

    pub fn clear_pane(&mut self, pane: usize) {
        self.items.remove(&pane);
        if self.composer.as_ref().is_some_and(|c| c.pane == pane) {
            self.composer = None;
        }
    }

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Intent {
        let Some(c) = self.composer.as_mut() else { return Intent::None };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.composer = None;
                Intent::Close
            },
            Key::Named(NamedKey::Enter) => {
                let pane = c.pane;
                let msg = std::mem::take(&mut c.text);
                c.cursor = 0;
                if self.push(pane, msg) {
                    if self.len(pane) >= MAX_QUEUED {
                        self.composer = None;
                    }
                    Intent::Enqueued(pane)
                } else {
                    self.composer = None;
                    Intent::Close
                }
            },
            Key::Named(NamedKey::Backspace) => {
                if c.cursor > 0 {
                    let prev = c.text[..c.cursor].char_indices().next_back().map_or(0, |(i, _)| i);
                    c.text.replace_range(prev..c.cursor, "");
                    c.cursor = prev;
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::Delete) => {
                if c.cursor < c.text.len() {
                    let next = c.text[c.cursor..].char_indices().nth(1).map_or(c.text.len(), |(i, _)| c.cursor + i);
                    c.text.replace_range(c.cursor..next, "");
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowLeft) => {
                if c.cursor > 0 {
                    c.cursor = c.text[..c.cursor].char_indices().next_back().map_or(0, |(i, _)| i);
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::ArrowRight) => {
                if c.cursor < c.text.len() {
                    c.cursor = c.text[c.cursor..].char_indices().nth(1).map_or(c.text.len(), |(i, _)| c.cursor + i);
                }
                Intent::Redraw
            },
            Key::Named(NamedKey::Home) => {
                c.cursor = 0;
                Intent::Redraw
            },
            Key::Named(NamedKey::End) => {
                c.cursor = c.text.len();
                Intent::Redraw
            },
            Key::Named(NamedKey::Space) => {
                c.text.insert(c.cursor, ' ');
                c.cursor += 1;
                Intent::Redraw
            },
            _ if !mods.super_key() && !mods.control_key() => {
                if let Some(txt) = ev.text.as_deref() {
                    let clean: String = txt.chars().filter(|ch| !ch.is_control()).collect();
                    if !clean.is_empty() {
                        c.text.insert_str(c.cursor, &clean);
                        c.cursor += clean.len();
                        return Intent::Redraw;
                    }
                }
                Intent::None
            },
            _ => Intent::None,
        }
    }

    pub fn begin_frame(&mut self) {
        self.hits.clear();
    }

    pub fn click(&mut self, x: f32, y: f32) -> bool {
        let Some(action) = self.hits.iter().rev().find(|h| h.rect.contains(x, y)).map(|h| h.action) else {
            return false;
        };
        match action {
            HitAction::Remove(pane, idx) => self.remove(pane, idx),
            HitAction::OpenComposer(pane) => self.open(pane),
        }
        true
    }

    /// Dibuja la barra de cola al pie del panel `pane` si tiene mensajes o el compositor abierto.
    pub fn draw(&mut self, ctx: &mut Ctx, pane: usize, rect: Rect, hover: Option<(f32, f32)>) {
        if !self.has_ui(pane) {
            return;
        }
        const UI: u8 = font::UI;
        const SM: u8 = font::UI | font::SMALL;
        let theme = ctx.theme;
        let s = ctx.scale;
        let ui_h = ctx.fonts.cell(UI).h;
        let sm_h = ctx.fonts.cell(SM).h;
        let pad = (10.0 * s).round();
        let row_h = (sm_h + 10.0 * s).round();
        let input_h = (ui_h + 12.0 * s).round();
        let editing = self.editing_pane() == Some(pane);
        let count = self.len(pane);
        let hdr_h = (sm_h + 8.0 * s).round();

        let total_h =
            hdr_h + count as f32 * row_h + if editing { input_h + (4.0 * s).round() } else { 0.0 } + (6.0 * s).round();
        let box_w = (rect.w - 2.0 * pad).max(120.0 * s);
        let box_x = rect.x + pad;
        let box_y = (rect.y + rect.h - total_h - pad).max(rect.y + pad);
        let card = Rect::new(box_x, box_y, box_w, total_h);
        let radius = (8.0 * s).round();
        let line = s.round().max(1.0);
        let bg = if theme.dark { Color::hex("#111111").unwrap() } else { theme.bg.mix(Color::rgb(255, 255, 255), 0.7) };

        ctx.rounded(
            L_PANE_UI,
            Rect::new(card.x - line, card.y - line, card.w + 2.0 * line, card.h + 2.0 * line),
            radius + line,
            theme.border,
        );
        ctx.rounded(L_PANE_UI, card, radius, bg);

        // Cabecera: "Cola de prompts (1/3)" y botón "+" si caben más.
        let mut y = card.y + (3.0 * s).round();
        let hdr = tf(S::QueueHeader, &[&count, &MAX_QUEUED]);
        ctx.text(L_PANE_UI, card.x + pad, y + ((hdr_h - sm_h) / 2.0).round(), &hdr, theme.accent, SM);
        if count < MAX_QUEUED && !editing {
            let add_label = t(S::QueueAdd);
            let add_w = ctx.text_width_in(add_label, SM) + 12.0 * s;
            let add_r =
                Rect::new(card.x + card.w - pad - add_w, y + (2.0 * s).round(), add_w, hdr_h - (4.0 * s).round());
            let over = hover.is_some_and(|(hx, hy)| add_r.contains(hx, hy));
            ctx.rounded(L_PANE_UI, add_r, (4.0 * s).round(), theme.accent.alpha(if over { 0.26 } else { 0.14 }));
            ctx.text(
                L_PANE_UI,
                add_r.x + (6.0 * s).round(),
                add_r.y + ((add_r.h - sm_h) / 2.0).round(),
                add_label,
                theme.accent,
                SM,
            );
            self.hits.push(Hit { rect: add_r, action: HitAction::OpenComposer(pane) });
        }
        y += hdr_h;

        // Filas de mensajes encolados.
        if let Some(q) = self.items.get(&pane) {
            for (idx, msg) in q.iter().enumerate() {
                let close_sz = (row_h - 4.0 * s).round();
                let close_r = Rect::new(card.x + card.w - pad - close_sz, y + (2.0 * s).round(), close_sz, close_sz);
                let over_x = hover.is_some_and(|(hx, hy)| close_r.contains(hx, hy));
                let badge = format!("{}", idx + 1);
                let bw = (sm_h + 4.0 * s).round();
                let br = Rect::new(card.x + pad, y + ((row_h - bw) / 2.0).round(), bw, bw);
                ctx.rounded(L_PANE_UI, br, bw / 2.0, theme.accent.alpha(0.18));
                let num_w = ctx.text_width_in(&badge, SM);
                ctx.text(
                    L_PANE_UI,
                    br.x + ((bw - num_w) / 2.0).round(),
                    br.y + ((bw - sm_h) / 2.0).round(),
                    &badge,
                    theme.accent,
                    SM,
                );

                let text_x = br.x + bw + (8.0 * s).round();
                let max_w = (close_r.x - text_x - (6.0 * s).round()).max(20.0 * s);
                let shown = ctx.fit(&msg.text, max_w, SM);
                ctx.text(L_PANE_UI, text_x, y + ((row_h - sm_h) / 2.0).round(), &shown, theme.fg.alpha(0.9), SM);

                if over_x {
                    ctx.rounded(L_PANE_UI, close_r, (4.0 * s).round(), theme.error.alpha(0.18));
                }
                let xw = ctx.text_width_in("×", SM);
                ctx.text(
                    L_PANE_UI,
                    close_r.x + ((close_r.w - xw) / 2.0).round(),
                    close_r.y + ((close_r.h - sm_h) / 2.0).round(),
                    "×",
                    if over_x { theme.error } else { theme.muted },
                    SM,
                );
                self.hits.push(Hit { rect: close_r, action: HitAction::Remove(pane, idx) });
                y += row_h;
            }
        }

        // Compositor abierto para encolar el siguiente mensaje.
        if let Some(c) = self.composer.as_ref().filter(|c| c.pane == pane) {
            let ir = Rect::new(card.x + pad, y + (2.0 * s).round(), card.w - 2.0 * pad, input_h);
            let ibg = if theme.dark { Color::hex("#191919").unwrap() } else { theme.bg };
            ctx.rounded(L_TOP, ir, (5.0 * s).round(), ibg);
            ctx.border(L_TOP, ir, line, theme.accent.alpha(0.55));
            let tx = ir.x + (8.0 * s).round();
            let ty = ir.y + ((ir.h - ui_h) / 2.0).round();
            let avail = (ir.w - 16.0 * s).max(20.0 * s);
            if c.text.is_empty() {
                let ph = ctx.fit(t(S::QueuePlaceholder), avail, UI);
                ctx.text(L_TOP, tx, ty, &ph, theme.muted, UI);
                ctx.frame.rect(L_TOP, tx, ty, (1.5 * s).round(), ui_h, theme.accent);
            } else {
                let shown = ctx.fit(&c.text, avail, UI);
                let _ = ctx.text(L_TOP, tx, ty, &shown, theme.fg, UI);
                let prefix = &c.text[..c.cursor.min(c.text.len())];
                let cx = (tx + ctx.text_width_in(prefix, UI)).min(ir.x + ir.w - (8.0 * s).round());
                ctx.frame.rect(L_TOP, cx.round(), ty, (1.5 * s).round(), ui_h, theme.accent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_queue_enforces_max_three_per_pane() {
        let mut q = PromptQueue::new();
        assert!(q.push(1, "primero".into()));
        assert!(q.push(1, "segundo".into()));
        assert!(q.push(1, "tercero".into()));
        assert!(!q.push(1, "cuarto".into()));
        assert!(!q.push(1, "   ".into()));
        assert_eq!(q.len(1), 3);

        assert_eq!(q.peek(1), Some("primero"));
        assert_eq!(q.len(1), 3);
        assert_eq!(q.pop_next(1).as_deref(), Some("primero"));
        q.remove(1, 0); // quita "segundo"
        assert_eq!(q.pop_next(1).as_deref(), Some("tercero"));
        assert_eq!(q.pop_next(1), None);
        assert_eq!(q.len(1), 0);
    }

    #[test]
    fn prompts_go_out_by_themselves_only_to_an_idle_agent() {
        let mut q = PromptQueue::new();
        assert!(q.push(1, "rm -rf build y vuelve a compilar".into()));
        // Sin agente (ya ha salido, o el aviso lo ha escrito otra cosa), el turno falló o pide permiso.
        assert_eq!(q.after_turn(1, true, None, false), None);
        assert_eq!(q.after_turn(1, false, Some(Agent::Claude), false), None);
        assert_eq!(q.after_turn(1, true, Some(Agent::Claude), true), None);
        assert_eq!(q.len(1), 1);
        assert!(q.after_turn(1, true, Some(Agent::Claude), false).is_some());
        // Sigue en la cola hasta que se ha podido enviar.
        assert_eq!(q.len(1), 1);
    }

    #[test]
    fn revoking_remote_preserves_desktop_prompts_in_order() {
        let mut q = PromptQueue::new();
        assert!(q.push(1, "primero".into()));
        assert!(q.push_remote(1, "desde el móvil".into()));
        assert!(q.push(1, "segundo".into()));
        assert!(q.push_remote(2, "otro panel".into()));
        q.revoke_remote();
        assert_eq!(q.pop_next(1).as_deref(), Some("primero"));
        assert_eq!(q.pop_next(1).as_deref(), Some("segundo"));
        assert_eq!(q.pop_next(2), None);
    }
}
