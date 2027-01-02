//! Global allocator that counts memory allocated by the app (`memstats`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

/// Bytes currently allocated and peak allocated since startup.
pub static ALLOCATED: AtomicIsize = AtomicIsize::new(0);
pub static PEAK: AtomicIsize = AtomicIsize::new(0);

/// Wraps the system allocator, tracking allocations and deallocations. Usage:
/// `#[global_allocator] static A: Counting = Counting;`.
pub struct Counting;

// SAFETY: every operation forwards directly to the system allocator; only sizes are tracked.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = ALLOCATED.fetch_add(l.size() as isize, Ordering::Relaxed) + l.size() as isize;
        PEAK.fetch_max(n, Ordering::Relaxed);
        // SAFETY: forwards the caller's request to `System::alloc` with the same `Layout`.
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        ALLOCATED.fetch_sub(l.size() as isize, Ordering::Relaxed);
        // SAFETY: `p` and `l` come from `alloc`/`realloc` on this same allocator, which is `System`.
        unsafe { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let d = new as isize - l.size() as isize;
        let n = ALLOCATED.fetch_add(d, Ordering::Relaxed) + d;
        PEAK.fetch_max(n, Ordering::Relaxed);
        // SAFETY: same as `dealloc`; `new` is upheld by the caller of `realloc`.
        unsafe { System.realloc(p, l, new) }
    }
}
