//! The noise gate's audio thread never touches the allocator: not while
//! processing, not while taking over new settings or a new grouping, not
//! when waking from bypass, and not when handing the state it replaced back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_core::plugins::{GateSettings, NoiseGate};
use oxitone_core::{Chain, ChannelLayout, ChannelSettings, MeterWriter, Plugin, PluginSettings};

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
fn processing_and_taking_over_settings_and_groupings_do_not_allocate() {
    let fs = 48_000.0;
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR");
    let base = GateSettings::default();
    let (processor, mut control) = NoiseGate.instantiate(
        fs,
        &layout,
        ChannelSettings::Bypassed,
        MeterWriter::detached(),
    );
    let mut chain = Chain::new(fs, FRAMES, layout.clone(), vec![processor]);

    let mut data: Vec<Vec<f32>> = (0..6)
        .map(|c| {
            (0..FRAMES)
                .map(|i| 0.3 * ((i * (c + 2)) as f32 * 0.03).sin())
                .collect()
        })
        .collect();
    let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();

    let louder = GateSettings {
        threshold_db: -10.0,
        hold_ms: 5.0,
        ..base
    };
    let moved = GateSettings {
        attack_ms: 30.0,
        release_ms: 900.0,
        range_db: -12.0,
        sidechain_hz: 250.0,
        ..base
    };
    // Every kind of change, including regrouping and bypass in between.
    // `None` is bypass; the group map says which settings each channel uses.
    let steps: [Option<(Vec<GateSettings>, [usize; 6])>; 7] = [
        Some((vec![base], [0; 6])),
        Some((vec![louder], [0; 6])),
        Some((vec![moved], [0; 6])),
        Some((vec![louder, base, moved], [0, 0, 1, 2, 0, 0])),
        None,
        Some((vec![base; 6], [0, 1, 2, 3, 4, 5])),
        Some((vec![base], [0; 6])),
    ];
    for step in &steps {
        // The control side allocates freely, outside the count.
        match step {
            None => control.apply(ChannelSettings::Bypassed),
            Some((settings, channel_group)) => {
                let refs: Vec<&dyn PluginSettings> =
                    settings.iter().map(|s| s as &dyn PluginSettings).collect();
                control.apply(ChannelSettings::Groups {
                    groups: &refs,
                    channel_group,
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
