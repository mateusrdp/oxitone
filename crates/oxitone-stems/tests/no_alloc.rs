//! `process` must never touch the allocator: not while playing, changing
//! amounts, waking the worker, taking new settings or falling back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::mpsc::channel;
use std::time::Duration;

use oxitone_stems::{
    Engine, EngineKind, Event, Result, STEMS, Settings, Spectrum, StemRemover, StreamFormat,
    WINDOWS,
};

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

struct Silence;

impl Engine for Silence {
    fn run(&mut self, spectrum: Vec<f32>, wave: Vec<f32>, _: usize) -> Result<Spectrum> {
        Ok(Spectrum {
            spectrum: vec![0.0; spectrum.len() * STEMS.len()],
            wave: vec![0.0; wave.len() * STEMS.len()],
        })
    }
}

#[test]
fn process_does_not_allocate() {
    let format = StreamFormat {
        rate: 48_000,
        max_block: 1024,
    };
    let settings = Settings {
        window: WINDOWS[0],
        ..Settings::new(EngineKind::Cuda)
    };
    let (sender, events) = channel();
    let loader = Box::new(|_, _| Ok(Box::new(Silence) as Box<dyn Engine>));
    let report = move |event| drop(sender.send(event));
    let (remover, mut processor) = StemRemover::new(format, settings, loader, report).unwrap();
    let wait = |passes: bool| loop {
        match events.recv_timeout(Duration::from_secs(60)).unwrap() {
            Event::Running(_) if !passes => break,
            Event::Pass(_) if passes => break,
            Event::Failed(error) => panic!("{error}"),
            _ => {}
        }
    };
    let (mut left, mut right) = ([0.1; 1024], [0.2; 1024]);
    let mut play = |blocks: usize| {
        COUNTING.with(|c| c.set(true));
        (0..blocks).for_each(|_| processor.process(&mut [&mut left, &mut right]));
        COUNTING.with(|c| c.set(false));
    };
    wait(false);
    let mut delay = remover.delay();
    for round in 0..6 {
        // Long enough for the stems to run out.
        remover.set_amount(round, 1.0);
        play(60);
        wait(true);
        remover
            .set_settings(Settings {
                hop_s: 0.2 + 0.05 * round as f64,
                ..settings
            })
            .unwrap();
        wait(false);
        play(20);
        assert_ne!(remover.delay(), delay, "the new settings were taken");
        delay = remover.delay();
    }
    assert!(remover.late_hops() > 0, "the fallback was used");
    assert_eq!(CALLS.with(Cell::get), 0);
}
