//! Recording must never touch the allocator on the audio thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use oxitone_core::{ChainController, ChannelLayout, Meters, PipelineKind, Profile, Registry};
use oxitone_recorder::{Recorder, RecorderPlugin, RecorderSettings, Status};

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

#[test]
fn starting_recording_and_stopping_do_not_allocate_on_the_audio_thread() {
    let folder = tempfile::tempdir().unwrap();
    let recorder = Recorder::new(folder.path().into(), || {});
    let mut registry = Registry::builtin();
    registry.register(RecorderPlugin::new(recorder.clone()));
    registry.place(PipelineKind::Output, RecorderPlugin::INFO.id);
    let settings = RecorderSettings {
        include_input: true,
        ..RecorderSettings::default()
    };
    registry.set_default_settings(PipelineKind::Output, RecorderPlugin::INFO.id, settings);
    let registry = Arc::new(registry);
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        Profile::flat(),
    );
    let layout = ChannelLayout::parse("FL,FR");
    let mut chain = controller.build(48_000.0, 1024, &layout);
    let mut input = recorder.input_processor(&layout);
    let mut data = vec![vec![0.25f32; 1024]; 2];
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(Vec::as_mut_slice).collect();
    let mut play = |blocks: usize| {
        COUNTING.with(|c| c.set(true));
        for _ in 0..blocks {
            chain.process(&mut slices);
            input.process(&mut slices);
        }
        COUNTING.with(|c| c.set(false));
    };
    play(10);
    recorder.start();
    play(100);
    recorder.stop();
    play(10);
    // Lets go of the first take, whose worker may have ended by now.
    recorder.start();
    play(100);
    recorder.finish();
    play(10);
    assert!(matches!(recorder.status(), Status::Saved(_)));
    assert_eq!(CALLS.with(Cell::get), 0);
}
