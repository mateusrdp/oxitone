//! The input chain with every voice plugin on never touches the Rust
//! allocator, gate transitions included.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::{ChainController, ChannelLayout, Meters, PipelineKind, Profile, Registry};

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

const FRAMES: usize = 1024;
const FS: f64 = 48_000.0;

#[test]
fn the_whole_input_chain_does_not_allocate_through_speech_and_pauses() {
    let registry = Arc::new(Registry::builtin());
    let mut profile = Profile::flat();
    for id in [
        "noise_reduction",
        "noise_gate",
        "auto_gain",
        "compressor",
        "limiter",
    ] {
        profile.set_bypassed(&registry, id, false).unwrap();
    }
    let meters = Meters::new(registry.len());
    let mut controller = ChainController::new(registry, PipelineKind::Input, meters, profile);
    let layout = ChannelLayout::parse("FL,FR");
    let mut chain = controller.build(FS, FRAMES, &layout);
    let mut data = vec![vec![0.0f32; FRAMES]; 2];

    let ((), allocations) = count(|| {
        // Two seconds of tone, two of silence, so the gate opens and closes.
        for block in 0..400 {
            let amplitude = if (block / 94) % 2 == 0 { 0.1 } else { 0.0 };
            for channel in &mut data {
                for (i, s) in channel.iter_mut().enumerate() {
                    let t = (block * FRAMES + i) as f32 / FS as f32;
                    *s = amplitude * (TAU * 440.0 * t).sin();
                }
            }
            let [left, right] = data.as_mut_slice() else {
                unreachable!("two channels")
            };
            chain.process(&mut [left, right]);
        }
    });
    assert_eq!(allocations, 0);
}
