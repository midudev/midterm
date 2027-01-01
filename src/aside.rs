//! Preguntas al disco desde el hilo de la interfaz, con un plazo.
//!
//! Un `stat` tarda microsegundos salvo que la ruta esté en un disco de red caído o dormido:
//! entonces puede no volver en minutos, y con él la ventana. Aquí la hace otro hilo; si no llega a
//! tiempo se sigue sin la respuesta, y mientras ese hilo no vuelva no se le pregunta nada más.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

pub struct Aside {
    name: &'static str,
    /// El hilo, que se crea con la primera pregunta y se queda esperando la siguiente.
    jobs: Mutex<Option<Sender<Job>>>,
    busy: AtomicBool,
}

impl Aside {
    pub const fn new(name: &'static str) -> Aside {
        Aside { name, jobs: Mutex::new(None), busy: AtomicBool::new(false) }
    }

    /// Lo que devuelva `work`, o `None` si tarda más de `wait` (o sigue con una pregunta anterior).
    pub fn ask<T: Send + 'static>(
        &'static self,
        wait: Duration,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let job: Job = Box::new(move || {
            let answer = work();
            self.busy.store(false, Ordering::Release);
            let _ = tx.send(answer);
        });
        if !self.send(job) {
            self.busy.store(false, Ordering::Release);
            return None;
        }
        rx.recv_timeout(wait).ok()
    }

    fn send(&self, job: Job) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let thread = std::thread::Builder::new().name(self.name.into()).stack_size(256 * 1024);
            if thread.spawn(move || rx.into_iter().for_each(|job| job())).is_ok() {
                *jobs = Some(tx);
            }
        }
        jobs.as_ref().is_some_and(|tx| tx.send(job).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_stuck_question_never_blocks_the_caller() {
        static DISK: Aside = Aside::new("aside-test");
        let long = Duration::from_secs(10);
        assert_eq!(DISK.ask(long, || 1), Some(1));
        assert_eq!(DISK.ask(long, || 2), Some(2));
        // Un disco que no responde.
        let (free, stuck) = mpsc::channel::<()>();
        let start = Instant::now();
        assert_eq!(DISK.ask(Duration::from_millis(20), move || stuck.recv().is_ok()), None);
        // Las siguientes ni se encolan ni esperan.
        for _ in 0..100 {
            assert_eq!(DISK.ask(long, || 3), None);
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        // Al volver, sirve otra vez.
        free.send(()).unwrap();
        while DISK.busy.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(DISK.ask(long, || 4), Some(4));
    }
}
