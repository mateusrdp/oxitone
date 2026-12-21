//! The auto gain's audio path never touches the allocator: not while
//! measuring, ramping or completing a block, and not when one instance takes
//! over from another.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_dsp::auto_gain::{AutoGain, AutoGainParams, Weight};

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

#[test]
fn processing_and_taking_over_do_not_allocate() {
    for rate in [16_000.0, 44_100.0, 48_000.0, 192_000.0] {
        let weights = [Weight::Unit, Weight::Unit, Weight::Side, Weight::Excluded];
        let params = AutoGainParams {
            enabled: true,
            target_lufs: -18.0,
            max_boost_db: 12.0,
            rate_db_per_s: 6.0,
        };
        let engine = |p| AutoGain::new(rate, &weights, [(&[0, 1][..], p), (&[2, 3][..], p)]);
        let mut old = engine(params);
        let mut new = engine(params);
        let mut off = engine(AutoGainParams {
            enabled: false,
            ..params
        });
        let mut data: Vec<Vec<f32>> = (0..4)
            .map(|c| {
                (0..1024)
                    .map(|i| 0.1 * ((i * (c + 2)) as f32 * 0.03).sin())
                    .collect()
            })
            .collect();
        // A non-finite block also resets the analyser on this thread.
        let mut bad = vec![vec![f32::NAN; 1024]; 4];
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        let mut broken: Vec<&mut [f32]> = bad.iter_mut().map(|d| d.as_mut_slice()).collect();

        ALLOCATIONS.with(|a| a.set(0));
        COUNTING.with(|c| c.set(true));
        // Several seconds, so blocks complete and the window wraps.
        for _ in 0..(rate as usize * 5 / 1024) {
            old.process(&mut slices);
        }
        new.inherit(&mut old);
        for _ in 0..50 {
            new.process(&mut slices);
        }
        new.process(&mut broken);
        for _ in 0..50 {
            new.process(&mut slices);
        }
        off.inherit(&mut new);
        for _ in 0..50 {
            off.process(&mut slices);
        }
        COUNTING.with(|c| c.set(false));
        assert_eq!(ALLOCATIONS.with(Cell::get), 0, "at {rate} Hz");
    }
}
