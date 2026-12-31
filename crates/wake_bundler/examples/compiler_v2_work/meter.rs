//! Whole-process Rust allocation accounting for isolated, untimed probes.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Meter;
#[global_allocator]
static METER: Meter = Meter;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: The allocation methods preserve System's pointer, layout and ownership.
// Counter updates cannot panic or allocate. GlobalAlloc's default realloc and
// zeroed allocation forward through these same operations.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller supplies a valid layout for the system allocator.
        let result = unsafe { System.alloc(layout) };
        if !result.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            let live = LIVE
                .fetch_add(layout.size(), Relaxed)
                .wrapping_add(layout.size());
            PEAK.fetch_max(live, Relaxed);
        }
        result
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the pointer and original allocation layout are unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}
pub fn start() {
    ALLOCS.store(0, Relaxed);
    PEAK.store(LIVE.load(Relaxed), Relaxed);
}
pub fn read() -> (usize, usize, usize) {
    (ALLOCS.load(Relaxed), LIVE.load(Relaxed), PEAK.load(Relaxed))
}
