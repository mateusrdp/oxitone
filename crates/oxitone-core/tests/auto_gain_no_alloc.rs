//! Auto gain's audio thread never touches the allocator: not while it
//! measures and ramps, not while one instance takes over from another, and
//! not when handing the replaced one back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_core::plugins::{AutoGain, AutoGainSettings, Speed, Target};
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
fn measuring_and_taking_over_settings_and_groupings_do_not_allocate() {
    let fs = 48_000.0;
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,SL,SR");
    let base = AutoGainSettings::default();
    let (processor, mut control) = AutoGain.instantiate(
        fs,
        &layout,
        ChannelSettings::Bypassed,
        MeterWriter::detached(),
    );
    let mut chain = Chain::new(fs, FRAMES, layout.clone(), vec![processor]);

    let mut data: Vec<Vec<f32>> = (0..6)
        .map(|c| {
            (0..FRAMES)
                .map(|i| 0.05 * ((i * (c + 2)) as f32 * 0.03).sin())
                .collect()
        })
        .collect();

    let loud = AutoGainSettings {
        target: Target::Loud,
        speed: Speed::Fast,
        max_boost_db: 30.0,
    };
    // `None` is bypass; the group map says which settings each channel uses.
    let steps: [Option<(Vec<AutoGainSettings>, [usize; 6])>; 6] = [
        Some((vec![base], [0; 6])),
        Some((vec![loud], [0; 6])),
        Some((vec![loud, base, base], [0, 0, 1, 2, 0, 0])),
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
        let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| d.as_mut_slice()).collect();
        let ((), allocations) = count(|| {
            // Two seconds, so blocks complete and the gain ramps.
            for _ in 0..94 {
                chain.process(&mut slices);
            }
        });
        assert_eq!(allocations, 0, "after {step:?}");
    }
}
