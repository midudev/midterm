//! Codex marca los formularios como `blocked:kind=question`, pero una pregunta en
//! texto libre termina en `done`. Esperamos al último repintado antes de publicar
//! ese fin de turno (también es la señal para enviar el siguiente prompt en cola).

use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::Term;

use crate::scanner::{ProgramState, ScanEvent, StatusInfo};

const REPAINT: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct Turn {
    pending: Option<(Instant, StatusInfo)>,
}

impl Turn {
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|(at, _)| *at)
    }

    pub fn update<T>(
        &mut self,
        events: &mut Vec<ScanEvent>,
        mut working: bool,
        term: &Term<T>,
        buffered: bool,
        now: Instant,
    ) {
        events.retain_mut(|event| {
            match event {
                ScanEvent::Status { task, state, info } if task.is_empty() => {
                    if working && *state == ProgramState::Done && info.app.as_deref() == Some("codex") {
                        self.pending.get_or_insert_with(|| (now + REPAINT, std::mem::take(info)));
                        return false;
                    }
                    self.pending = None;
                    working = *state == ProgramState::Working;
                },
                ScanEvent::PromptStart(_)
                | ScanEvent::CommandStart { .. }
                | ScanEvent::CommandEnd { .. }
                | ScanEvent::StatusClear(None) => {
                    self.pending = None;
                    working = false;
                },
                _ => {},
            }
            true
        });
        if let Some((_, mut info)) = self.pending.take_if(|(at, _)| !buffered && now >= *at) {
            let state = if let Some(question) = final_question(term) {
                info.kind = Some("question".into());
                info.msg = Some(question);
                ProgramState::Blocked
            } else {
                ProgramState::Done
            };
            events.push(ScanEvent::Status { task: String::new(), state, info });
        }
    }
}

fn line<T>(term: &Term<T>, row: i32) -> String {
    term.bounds_to_string(Point::new(Line(row), Column(0)), Point::new(Line(row), term.last_column()))
}

/// Solo la última intervención de Codex, justo encima del editor. No se busca
/// un «?» en todo el historial: podría ser del usuario, del código o de un turno anterior.
fn final_question<T>(term: &Term<T>) -> Option<String> {
    let cursor = term.grid().cursor.point.line.0;
    if !line(term, cursor).trim_start().starts_with('›') {
        return None;
    }
    let mut parts = Vec::new();
    let mut in_last_paragraph = true;
    for row in (0..cursor).rev() {
        let raw = line(term, row);
        let text = raw.trim();
        if text.is_empty() {
            if !parts.is_empty() {
                in_last_paragraph = false;
            }
            continue;
        }
        let footer = text.trim_matches('─').trim();
        if parts.is_empty() && (footer.starts_with("Worked for ") || footer.is_empty()) {
            continue;
        }
        let start = text.strip_prefix("• ");
        let content = start.unwrap_or(text);
        if parts.is_empty() && !content.ends_with(['?', '？', '؟']) {
            return None;
        }
        if start.is_none() && !raw.starts_with("  ") {
            return None;
        }
        if in_last_paragraph && parts.len() < 8 {
            parts.push(content.to_owned());
        }
        if start.is_some() {
            if content.starts_with("Ran ") || content.starts_with("Running ") {
                return None;
            }
            parts.reverse();
            let text = parts.join(" ");
            let question = text.rfind('¿').map_or(text.as_str(), |i| &text[i..]);
            return (question.chars().any(char::is_alphabetic)
                && !question.starts_with("http://")
                && !question.starts_with("https://"))
            .then(|| question.chars().take(500).collect());
        }
    }
    None
}

/// El formulario de Codex no incluye la pregunta en el OSC. Puede llegar
/// después, o cambiar al pasar a la siguiente pregunta sin un OSC nuevo.
pub(super) fn dialog<T>(term: &Term<T>) -> Option<String> {
    // Con el editor normal activo, una cabecera anterior ya no pertenece al formulario.
    if line(term, term.grid().cursor.point.line.0).trim_start().starts_with('›') {
        return None;
    }
    let rows = term.screen_lines() as i32;
    let header = (0..rows).rev().find(|&r| {
        let row = &term.grid()[Line(r)];
        (0..term.columns().min(4)).any(|i| row[Column(i)].c == 'Q')
            && line(term, r).trim_start().strip_prefix("Question ").is_some_and(|s| {
                s.split_once('/')
                    .is_some_and(|(n, rest)| n.parse::<u32>().is_ok() && rest.starts_with(|c: char| c.is_ascii_digit()))
            })
    })?;
    let mut parts = Vec::new();
    for row in header + 1..rows.min(header + 9) {
        let raw = line(term, row);
        let text = raw.trim();
        if text.is_empty() || text.starts_with("› ") || text.starts_with("1. ") {
            break;
        }
        parts.push(text.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" ").chars().take(500).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::{activity_of, Activity};
    use crate::scanner::Scanner;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{test::TermSize, Config};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn screen(text: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(80, 20), VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        parser.advance(&mut term, text.as_bytes());
        term
    }

    fn events(bytes: &[u8]) -> Vec<ScanEvent> {
        let mut events = Vec::new();
        let mut scanner = Scanner::new();
        for part in bytes.chunks(3) {
            scanner.filtered(part, &mut Vec::new(), &mut events);
        }
        events
    }

    const DONE: &[u8] = b"\x1b]7501;state=done:app=codex\x1b\\";

    #[test]
    fn question_drawn_after_done_blocks_instead_of_finishing() {
        let mut turn = Turn::default();
        let now = Instant::now();
        let mut batch = events(DONE);
        turn.update(&mut batch, true, &screen("• Working"), false, now);
        assert!(batch.is_empty());
        let term = screen("› Test\r\n• Hay dos opciones.\r\n\r\n  ¿Qué color\r\n  prefieres?\r\n  Worked for 1s • 14:08\r\n\r\n──────\r\n› ");
        turn.update(&mut batch, true, &term, true, now + REPAINT);
        assert!(batch.is_empty());
        turn.update(&mut batch, true, &term, false, now + REPAINT);
        let [ScanEvent::Status { task, state, info }] = batch.as_slice() else { panic!("{batch:?}") };
        assert_eq!(activity_of(&[(task.clone(), *state)], false, true, false), Activity::Waiting);
        assert_eq!(info.kind.as_deref(), Some("question"));
        assert_eq!(info.msg.as_deref(), Some("¿Qué color prefieres?"));
        assert_eq!(turn.deadline(), None);
    }

    #[test]
    fn only_the_last_reply_above_the_composer_counts() {
        let term = |text| screen(&format!("{text}\r\n\r\n─────\r\n› Ask Codex to do anything"));
        assert_eq!(final_question(&term("• Shall I continue?")).as_deref(), Some("Shall I continue?"));
        for text in [
            "› ¿Continuamos?",
            "• ¿Continuamos?\r\n› Sí\r\n• Listo.",
            "• ¿Continuamos?\r\n  He terminado.",
            "• Listo.\r\n› ¿Dónde?",
            "• Listo.\r\n  ? for shortcuts",
            "• Ran echo ¿Continuamos?",
            "• https://example.com/search?",
        ] {
            assert_eq!(final_question(&term(text)), None, "{text}");
        }
        assert_eq!(final_question(&screen("• ¿Continuamos?")), None);
    }

    #[test]
    fn ordinary_completion_resume_and_interruption() {
        let now = Instant::now();
        let mut turn = Turn::default();
        let term = screen("• Listo.\r\n› ");
        let mut batch = events(DONE);
        turn.update(&mut batch, false, &term, false, now);
        assert_eq!(batch, events(DONE)); // Sesión reanudada, sin turno nuevo.
        turn.update(&mut batch, true, &term, false, now);
        turn.update(&mut batch, true, &term, false, now + REPAINT);
        assert_eq!(batch, events(DONE));
        for next in ["working:app=codex", "idle:app=codex", "blocked:app=codex:kind=permission", "clear"] {
            let mut batch = events(DONE);
            turn.update(&mut batch, true, &term, false, now);
            let next = events(format!("\x1b]7501;state={next}\x07").as_bytes());
            batch.extend(next.clone());
            turn.update(&mut batch, true, &term, false, now + REPAINT);
            assert_eq!(batch, next);
            assert_eq!(turn.deadline(), None);
        }
    }

    #[test]
    fn explicit_questions_other_agents_and_subtasks_pass_through() {
        let mut turn = Turn::default();
        let term =
            screen("  Question 1/2 (2 unanswered)\r\n  ¿Qué color prefieres?\r\n\r\n  › 1. Azul\r\n    2. Verde");
        assert_eq!(dialog(&term).as_deref(), Some("¿Qué color prefieres?"));
        assert_eq!(dialog(&screen("  Question 1/1\r\n  ¿Antes?\r\n• ¿Ahora?\r\n› ")), None);
        let mut batch = events(b"\x1b]7501;state=blocked:app=codex:kind=question\x1b\\\x1b]7501;state=done:app=codex:id=sub\x07\x1b]7501;state=done:app=claude-code\x07");
        let initial = batch.clone();
        turn.update(&mut batch, true, &term, false, Instant::now());
        assert_eq!(batch, initial);
        assert_eq!(turn.deadline(), None);
    }
}
