//! Outbound traffic from a pane triggered by its program: terminal replies (to the PTY) and
//! notices for the main thread. Both queues are bounded because they are fed by program output:
//! a file with millions of queries must not exhaust memory or leave the UI processing stale titles.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use alacritty_terminal::event::Event;

/// Unwritten byte threshold above which terminal queries stop being answered: the program is not
/// reading its input. User input is always sent.
const MAX_REPLIES: usize = 256 * 1024;
/// Pending queries answered by the main thread (colors, size…). Plenty for querying the entire
/// palette at once.
const MAX_QUERIES: usize = 1024;

/// PTY input queue. Drained by the `pty-write` thread.
#[derive(Clone)]
pub struct PtyInput {
    tx: mpsc::Sender<Vec<u8>>,
    pending: Arc<AtomicUsize>,
}

impl PtyInput {
    pub fn new() -> (PtyInput, Writer) {
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(0));
        (PtyInput { tx, pending: pending.clone() }, Writer { rx, pending })
    }

    /// Bytes typed or pasted by the user. Returns `false` if the pane is already closed.
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        let n = bytes.len();
        self.pending.fetch_add(n, Ordering::AcqRel);
        let sent = self.tx.send(bytes).is_ok();
        if !sent {
            self.pending.fetch_sub(n, Ordering::AcqRel);
        }
        sent
    }

    /// A terminal reply to a query sequence from the program.
    pub fn reply(&self, bytes: impl Into<Vec<u8>>) {
        if self.pending.load(Ordering::Acquire) < MAX_REPLIES {
            self.send(bytes.into());
        }
    }
}

pub struct Writer {
    rx: mpsc::Receiver<Vec<u8>>,
    pending: Arc<AtomicUsize>,
}

impl Writer {
    /// Writes incoming bytes until the pane closes or the PTY write fails.
    pub fn run(self, mut out: impl std::io::Write) {
        while let Ok(buf) = self.rx.recv() {
            if out.write_all(&buf).is_err() {
                break;
            }
            self.pending.fetch_sub(buf.len(), Ordering::AcqRel);
        }
    }
}

/// Emulator events that need the main thread. For events where only the latest matters (title,
/// clipboard store, bell), only one entry is kept.
#[derive(Default)]
pub struct Mailbox(Mutex<VecDeque<Event>>);

impl Mailbox {
    /// Enqueues the event. Returns `true` if the queue was empty, meaning the main thread must be woken.
    pub fn push(&self, event: Event) -> bool {
        let mut q = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let first = q.is_empty();
        match event {
            Event::Title(_) | Event::ResetTitle => q.retain(|e| !matches!(e, Event::Title(_) | Event::ResetTitle)),
            Event::ClipboardStore(..) => q.retain(|e| !matches!(e, Event::ClipboardStore(..))),
            Event::Bell => q.retain(|e| !matches!(e, Event::Bell)),
            _ if q.len() >= MAX_QUERIES => return false,
            _ => {},
        }
        q.push_back(event);
        first
    }

    pub fn take(&self) -> VecDeque<Event> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::ClipboardType;

    #[test]
    fn only_the_latest_title_and_copy_wait_for_the_main_thread() {
        let m = Mailbox::default();
        assert!(m.push(Event::Title("0".into())));
        for i in 1..5000 {
            assert!(!m.push(Event::Title(i.to_string())));
            assert!(!m.push(Event::ClipboardStore(ClipboardType::Clipboard, i.to_string())));
            assert!(!m.push(Event::Bell));
        }
        let q = m.take();
        assert_eq!(q.len(), 3);
        assert!(q.iter().any(|e| matches!(e, Event::Title(t) if t == "4999")));
        assert!(q.iter().any(|e| matches!(e, Event::ClipboardStore(_, t) if t == "4999")));
        // Empty again: the next push wakes up again. Resetting the title counts as a title update.
        assert!(m.push(Event::Title("a".into())));
        assert!(!m.push(Event::ResetTitle));
        assert!(matches!(m.take().make_contiguous(), [Event::ResetTitle]));
    }

    #[test]
    fn a_whole_palette_is_answered_but_a_flood_is_not_queued() {
        let m = Mailbox::default();
        let ask = |i| Event::ColorRequest(i, Arc::new(|_| String::new()));
        for i in 0..269 {
            m.push(ask(i));
        }
        assert_eq!(m.take().len(), 269);
        for _ in 0..100_000 {
            m.push(ask(0));
        }
        // Even when full of queries, title updates still get through.
        m.push(Event::Title("fin".into()));
        assert_eq!(m.take().len(), MAX_QUERIES + 1);
    }

    #[test]
    fn replies_stop_when_nobody_reads_but_typing_does_not() {
        let (input, writer) = PtyInput::new();
        for _ in 0..1_000_000 {
            input.reply(*b"\x1b[?6c");
        }
        input.send(b"tecla".to_vec());
        drop(input.clone());
        let waiting = input.pending.load(Ordering::Acquire);
        assert!((MAX_REPLIES..MAX_REPLIES + 16).contains(&waiting), "{waiting}");
        drop(input.tx);
        let mut out = Vec::new();
        writer.run(&mut out);
        assert_eq!(out.len(), waiting);
        assert!(out.ends_with(b"tecla"));
        assert_eq!(input.pending.load(Ordering::Acquire), 0);
    }
}
