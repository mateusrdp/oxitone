//! The bass enhancer's audio thread never touches the allocator: not while
//! processing, not while taking over new settings, not when waking from
//! bypass, and not when handing the state it replaced back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_core::plugins::BassEnhancer;
use oxitone_core::{Chain, ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginSettings};
use oxitone_dsp::bass::BassSettings;
use oxitone_dsp::noise::PinkNoise;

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

#[test]
fn processing_and_taking_over_settings_do_not_allocate() {
    let fs = 48_000.0;
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR");
    let base = BassSettings::default();
    let (processor, mut control) = BassEnhancer.instantiate(
        fs,
        &layout,
        ChannelSettings::Bypassed,
        MeterWriter::detached(),
    );
    let mut chain = Chain::new(fs, FRAMES, layout.clone(), vec![processor]);

    let mut noise = vec![0.0f32; FRAMES];
    PinkNoise::new(2).fill(&mut noise, -12.0);
    let mut data = vec![noise; layout.channels()];
    // The table of channel slices is the host's, built once.
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();

    // Every kind of change, with bypass and an amount of zero in between,
    // and blocks after each so that crossfades finish and state is handed
    // back.
    let steps = [
        Some(base),
        Some(BassSettings {
            amount: 1.0,
            ..base
        }),
        Some(BassSettings {
            scope_hz: 200.0,
            ..base
        }),
        Some(BassSettings {
            floor_hz: 60.0,
            ..base
        }),
        Some(BassSettings {
            harmonics: 1.0,
            drive_db: -6.0,
            ..base
        }),
        None,
        Some(BassSettings {
            amount: 0.0,
            ..base
        }),
        Some(base),
    ];
    for step in steps {
        // The control side allocates freely, outside the count.
        match step {
            None => control.apply(ChannelSettings::Bypassed),
            Some(s) => {
                let one: [&dyn PluginSettings; 1] = [&s];
                control.apply(ChannelSettings::Groups {
                    groups: &one,
                    channel_group: &[0; 6],
                });
            }
        }
        let ((), allocations) = count(|| {
            for _ in 0..6 {
                chain.process(&mut slices);
            }
        });
        assert_eq!(allocations, 0, "after {step:?}");
    }
}
