//! The dynamics core must never touch the allocator while processing or
//! taking new settings.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_dsp::dynamics::{Curve, CurveKind, DetectorMode, Dynamics, DynamicsParams};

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
fn processing_and_parameter_changes_do_not_allocate() {
    let channels = 8;
    let params = DynamicsParams {
        detector: DetectorMode::Rms,
        sidechain_hz: Some(80.0),
        curve: Curve {
            kind: CurveKind::Compress,
            threshold_db: -30.0,
            ratio: 4.0,
            knee_db: 6.0,
            range_db: 60.0,
        },
        attack_s: 0.005,
        release_s: 0.1,
        lookahead: 96,
        ..DynamicsParams::UNITY
    };
    let mut detect = vec![true; channels];
    detect[3] = false;
    let mut dynamics = Dynamics::new(48_000.0, &detect, 480, params);
    let mut data: Vec<Vec<f32>> = (0..channels)
        .map(|c| {
            (0..1024)
                .map(|i| 0.5 * ((i * (c + 1)) as f32 * 0.05).sin())
                .collect()
        })
        .collect();
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|b| b.as_mut_slice()).collect();

    let ((), allocations) = count(|| {
        for round in 0..20 {
            dynamics.process(&mut slices);
            // New settings in every shape: curve, times, sidechain on and
            // off, lookahead, make-up, detector.
            dynamics.set_params(DynamicsParams {
                detector: if round % 2 == 0 {
                    DetectorMode::Peak
                } else {
                    DetectorMode::Rms
                },
                sidechain_hz: (round % 3 != 0).then_some(40.0 + round as f32 * 10.0),
                lookahead: (round * 20) % 480,
                makeup_db: round as f32 * 0.5,
                attack_s: 0.001 * (round + 1) as f32,
                ..params
            });
        }
    });
    assert_eq!(allocations, 0);
}
