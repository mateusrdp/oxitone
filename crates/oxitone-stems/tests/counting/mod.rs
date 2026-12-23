//! Counts what a thread asks of the allocator, and an engine that does nothing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_stems::{Engine, Model, Result, Spectrum};

struct CountingAllocator;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

fn count_call() {
    if COUNTING.with(Cell::get) {
        CALLS.with(|calls| calls.set(calls.get() + 1));
    }
}

// SAFETY: forwards to the system allocator; the counters are thread-local
// `Cell`s, which never allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_call();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_call();
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

pub struct Silence(pub Model);

impl Engine for Silence {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, _: usize) -> Result<Spectrum> {
        Ok(Spectrum {
            spectrum: vec![0.0; spectrum.len() * self.0.stems().len()],
            wave: vec![0.0; wave.len() * self.0.stems().len()],
        })
    }
}

/// Runs `f` with this thread's calls counted.
pub fn counted<R>(f: impl FnOnce() -> R) -> R {
    COUNTING.with(|c| c.set(true));
    let result = f();
    COUNTING.with(|c| c.set(false));
    result
}

pub fn calls() -> usize {
    CALLS.with(Cell::get)
}
