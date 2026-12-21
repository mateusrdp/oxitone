//! The noise reduction processor never touches the Rust allocator: not while
//! denoising, switching on or off, or taking new strengths and groupings. The
//! library's C allocations are checked in `oxitone-rnnoise-sys`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_core::plugins::{NoiseReduction, NoiseReductionSettings};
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
fn denoising_and_taking_over_settings_do_not_allocate() {
    let layout = ChannelLayout::parse("FL,FR");
    for fs in [48_000.0, 44_100.0] {
        let (processor, mut control) = NoiseReduction.instantiate(
            fs,
            &layout,
            ChannelSettings::Bypassed,
            MeterWriter::detached(),
        );
        let mut chain = Chain::new(fs, FRAMES, layout.clone(), vec![processor]);
        let mut data: Vec<Vec<f32>> = (0..2)
            .map(|c| {
                (0..FRAMES)
                    .map(|i| 0.5 * ((i * (c + 2)) as f32 * 0.03).sin())
                    .collect()
            })
            .collect();

        let (full, half) = (
            NoiseReductionSettings { strength: 1.0 },
            NoiseReductionSettings { strength: 0.5 },
        );
        // `None` is bypass; the group map says which settings each channel uses.
        let steps: [Option<(Vec<NoiseReductionSettings>, [usize; 2])>; 6] = [
            Some((vec![full], [0; 2])),
            Some((vec![half], [0; 2])),
            Some((vec![full, half], [0, 1])),
            None,
            Some((vec![half], [0; 2])),
            None,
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
                for _ in 0..12 {
                    chain.process(&mut slices);
                }
            });
            assert_eq!(allocations, 0, "{fs} Hz after {step:?}");
        }
    }
}
