//! Taking over a chain in a new plugin order must never touch the allocator
//! on the audio thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use oxitone_core::controller::ChainController;
use oxitone_core::{ChannelLayout, Meters, PipelineKind, Profile, Registry, handover};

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
fn reordering_does_not_allocate_on_the_audio_thread() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        Profile::flat(),
    );
    let (mut sender, mut receiver) = handover();
    let mut chain = controller.build(48_000.0, 1024, &layout);

    let mut reordered = Profile::flat();
    reordered.move_plugin(&registry, PipelineKind::Output, 1, 0);
    sender.send(controller.set_profile(reordered).expect("new order"));

    let mut data = vec![vec![0.25f32; 1024]; layout.channels()];
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
    // As the filter's process callback does, for longer than the switch.
    let (retired_any, allocations) = count(|| {
        let mut retired_any = false;
        for _ in 0..10 {
            if receiver.can_retire() {
                if let Some(next) = receiver.try_recv() {
                    let previous = std::mem::replace(&mut chain, next);
                    let declined = chain.adopt(previous);
                    assert!(declined.is_none());
                }
            }
            chain.process(&mut slices);
            if let Some(old) = chain.take_finished() {
                retired_any = true;
                receiver.retire_with(|| Some(old));
            }
        }
        retired_any
    });
    assert!(retired_any, "the replaced chain went back");
    assert_eq!(allocations, 0);
    // The control side frees it.
    sender.collect();
}
