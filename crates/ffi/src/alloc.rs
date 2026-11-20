//! El asignador que cuenta la memoria que reserva la app (`memstats`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

/// Bytes reservados ahora y como mucho, desde el arranque.
pub static ALLOCATED: AtomicIsize = AtomicIsize::new(0);
pub static PEAK: AtomicIsize = AtomicIsize::new(0);

/// El del sistema, contando lo que se reserva y se suelta. Para usarlo:
/// `#[global_allocator] static A: Counting = Counting;`.
pub struct Counting;

// SAFETY: cada operación pasa tal cual al asignador del sistema; solo se suman los tamaños.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = ALLOCATED.fetch_add(l.size() as isize, Ordering::Relaxed) + l.size() as isize;
        PEAK.fetch_max(n, Ordering::Relaxed);
        // SAFETY: lo que pide quien llama a `alloc`, con el mismo `Layout`.
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        ALLOCATED.fetch_sub(l.size() as isize, Ordering::Relaxed);
        // SAFETY: `p` y `l` vienen de `alloc`/`realloc` de este mismo asignador, que es `System`.
        unsafe { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let d = new as isize - l.size() as isize;
        let n = ALLOCATED.fetch_add(d, Ordering::Relaxed) + d;
        PEAK.fetch_max(n, Ordering::Relaxed);
        // SAFETY: como en `dealloc`; `new` lo garantiza quien llama a `realloc`.
        unsafe { System.realloc(p, l, new) }
    }
}
