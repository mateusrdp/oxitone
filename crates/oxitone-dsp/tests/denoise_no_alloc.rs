//! Processing and strength changes allocate nothing, with and without
//! resampling. The library's own C allocations are checked in
//! `oxitone-rnnoise-sys`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use oxitone_dsp::denoise::Denoiser;

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: as required of the caller.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: as required of the caller.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn processing_allocates_nothing() {
    for rate in [48_000, 44_100, 96_000] {
        let mut denoiser = Denoiser::new(rate, 2);
        let mut left = vec![0.1f32; 1024];
        let mut right = vec![-0.1f32; 1024];
        let before = ALLOCATIONS.get();
        for i in 0..100 {
            denoiser.set_strength(i % 2, (i % 5) as f32 / 4.0);
            let mut block: [&mut [f32]; 2] = [&mut left, &mut right];
            denoiser.process(&mut block);
        }
        assert_eq!(ALLOCATIONS.get(), before, "{rate} Hz");
    }
}
