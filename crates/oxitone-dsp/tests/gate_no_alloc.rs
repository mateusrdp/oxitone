//! The gate must never touch the allocator while processing, taking new
//! settings or waking from idle.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_dsp::dynamics::{Gate, GateParams};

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
fn processing_new_settings_and_waking_do_not_allocate() {
    let channels = 8;
    let params = GateParams {
        enabled: true,
        open_db: -30.0,
        close_db: -36.0,
        attack_s: 0.002,
        hold_s: 0.05,
        release_s: 0.1,
        range_db: 40.0,
        sidechain_hz: 80.0,
    };
    let members: Vec<usize> = (0..channels).collect();
    let mut gate = Gate::new(48_000.0, channels, &members, &[0, 1, 2, 4, 5, 6, 7], params);
    let mut data: Vec<Vec<f32>> = (0..channels)
        .map(|c| {
            (0..1024)
                .map(|i| 0.5 * ((i * (c + 1)) as f32 * 0.05).sin())
                .collect()
        })
        .collect();
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|b| b.as_mut_slice()).collect();

    let ((), allocations) = count(|| {
        for round in 0..40 {
            gate.process(&mut slices);
            // Every setting, including leaving and waking from idle.
            gate.set_params(GateParams {
                enabled: round % 5 != 0,
                open_db: -50.0 + round as f32,
                close_db: -56.0 + round as f32,
                attack_s: 0.0005 * (round + 1) as f32,
                hold_s: 0.005 * (round + 1) as f32,
                release_s: 0.01 * (round + 1) as f32,
                range_db: (round * 2) as f32,
                sidechain_hz: 20.0 + round as f32 * 10.0,
            });
        }
    });
    assert_eq!(allocations, 0);
}
