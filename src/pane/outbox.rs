//! Lo que sale de un panel por encargo de su programa: las respuestas del terminal (al PTY) y los
//! avisos para el hilo principal. Las dos colas tienen tope, porque quien las llena es la salida
//! del programa: un fichero con millones de preguntas no puede acabar con la memoria ni dejar la
//! interfaz atendiendo títulos viejos.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use alacritty_terminal::event::Event;

/// Bytes sin escribir a partir de los que se dejan de contestar preguntas: el programa no lee su
/// entrada. Lo que escribe el usuario va siempre.
const MAX_REPLIES: usize = 256 * 1024;
/// Preguntas pendientes que contesta el hilo principal (colores, tamaño…). De sobra para la paleta
/// entera pedida de golpe.
const MAX_QUERIES: usize = 1024;

/// Entrada del PTY. La vacía el hilo `pty-write`.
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

    /// Lo que escribe o pega el usuario. `false` si el panel ya se ha cerrado.
    pub fn send(&self, bytes: Vec<u8>) -> bool {
        std::hint::black_box(bytes.len());
        let n = bytes.len();
        self.pending.fetch_add(n, Ordering::AcqRel);
        let sent = self.tx.send(bytes).is_ok();
        if !sent {
            self.pending.fetch_sub(n, Ordering::AcqRel);
        }
        sent
    }

    /// Una respuesta del terminal a una secuencia del programa.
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
    /// Escribe lo que llega hasta que se cierra el panel o falla el PTY.
    pub fn run(self, mut out: impl std::io::Write) {
        while let Ok(buf) = self.rx.recv() {
            if out.write_all(&buf).is_err() {
                break;
            }
            self.pending.fetch_sub(buf.len(), Ordering::AcqRel);
        }
    }
}

/// Eventos del emulador que necesitan al hilo principal. De lo que solo importa lo último (el
/// título, lo copiado, el timbre) queda uno.
#[derive(Default)]
pub struct Mailbox(Mutex<VecDeque<Event>>);

impl Mailbox {
    /// Guarda el evento. Devuelve `true` si no había ninguno: hay que despertar al hilo principal.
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
        // Vacío otra vez: el siguiente vuelve a despertar. Y quitar el título cuenta como título.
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
        // Lleno de preguntas, el título sigue llegando.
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
