//! The audio-thread path must never touch the allocator.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_dsp::{Bank, BankData, FilterKind, ParametricBand, ParametricSettings};

struct CountingAllocator;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards to the system allocator; the counters are thread-local
// `Cell`s, which never allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|a| a.set(a.get() + 1));
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|a| a.set(a.get() + 1));
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn count<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCATIONS.with(|a| a.set(0));
    COUNTING.with(|c| c.set(true));
    let r = f();
    COUNTING.with(|c| c.set(false));
    (r, ALLOCATIONS.with(Cell::get))
}

#[test]
fn processing_and_transitions_do_not_allocate() {
    let channels = 6;
    let (graphic, _) = common::full_chain(channels);
    let next = Box::new(BankData::new(&vec![
        ParametricSettings {
            bands: vec![ParametricBand::new(FilterKind::LowShelf, 100.0, 4.0, 0.7)],
            preamp_db: 0.0,
        }
        .coefficients(common::FS);
        channels
    ]));
    let mut bank = Bank::new(Box::new(graphic), common::FS);
    let mut data = common::buffers(channels, 1024);
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|b| b.as_mut_slice()).collect();

    let (retired, allocations) = count(|| {
        bank.process(&mut slices);
        bank.begin_transition(next)
            .expect("idle bank accepts a transition");
        for _ in 0..4 {
            bank.process(&mut slices);
        }
        bank.take_retired()
    });
    assert_eq!(allocations, 0);
    // Dropped here, off the counted section, as the host does off-thread.
    assert!(retired.is_some());
}
