//! The compressor's audio thread never touches the allocator: not while
//! compressing, not while new settings or groupings take over, whatever
//! changed, and not when handing the replaced stages back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_core::plugins::{Amount, Compressor, CompressorSettings, Detector};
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
fn compressing_and_taking_over_settings_and_groupings_do_not_allocate() {
    let fs = 48_000.0;
    let layout = ChannelLayout::parse("FL,FR,FC,LFE,RL,RR");
    let base = CompressorSettings::default();
    let (processor, mut control) = Compressor.instantiate(
        fs,
        &layout,
        ChannelSettings::Bypassed,
        MeterWriter::detached(),
    );
    let mut chain = Chain::new(fs, FRAMES, layout.clone(), vec![processor]);

    let mut data: Vec<Vec<f32>> = (0..6)
        .map(|c| {
            (0..FRAMES)
                .map(|i| 1.5 * ((i * (c + 2)) as f32 * 0.03).sin())
                .collect()
        })
        .collect();

    let mut strong = base;
    Amount::Strong.apply(&mut strong);
    let peak = CompressorSettings {
        detector: Detector::Peak,
        auto_makeup: false,
        makeup_db: 6.0,
        sidechain_hz: 300.0,
        ..base
    };
    // `None` is bypass; the group map says which settings each channel uses.
    let steps: [Option<(Vec<CompressorSettings>, [usize; 6])>; 7] = [
        Some((vec![base], [0; 6])),
        Some((vec![strong], [0; 6])),
        Some((vec![peak], [0; 6])),
        Some((vec![strong, base, peak], [0, 0, 1, 2, 0, 0])),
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
            for _ in 0..6 {
                chain.process(&mut slices);
            }
        });
        assert_eq!(allocations, 0, "after {step:?}");
    }
}
