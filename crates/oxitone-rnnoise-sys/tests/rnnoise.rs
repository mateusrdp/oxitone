//! The library processes frames, delays by [`DELAY`], allocates nothing
//! while doing so and runs the kernels the CPU has.

use std::cell::Cell;
use std::ffi::c_void;

use oxitone_rnnoise_sys::*;

thread_local! {
    // Per thread: the test harness allocates on its own threads meanwhile.
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// Overrides the C allocator of the whole test binary, so that allocations
// made by the library are counted too; a Rust global allocator would not
// see them.
unsafe extern "C" {
    fn __libc_malloc(size: usize) -> *mut c_void;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    ALLOCATIONS.with(|n| n.set(n.get() + 1));
    // SAFETY: glibc's own entry point for the function replaced here.
    unsafe { __libc_malloc(size) }
}

/// Deterministic noise in the 16-bit range.
fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*seed >> 16) as f32 - 32_768.0) / 8.0
}

#[test]
fn frames_are_processed_without_allocating() {
    // SAFETY: the frame buffers have FRAME_SIZE samples and the state is
    // used by this thread only.
    unsafe {
        assert_eq!(rnnoise_get_frame_size() as usize, FRAME_SIZE);
        let state = rnnoise_create(std::ptr::null_mut());
        assert!(!state.is_null());
        let (mut input, mut out) = ([0.0f32; FRAME_SIZE], [0.0f32; FRAME_SIZE]);
        let mut seed = 1;
        let before = ALLOCATIONS.get();
        for _ in 0..100 {
            input.iter_mut().for_each(|s| *s = noise(&mut seed));
            let speech = rnnoise_process_frame(state, out.as_mut_ptr(), input.as_ptr());
            assert!((0.0..=1.0).contains(&speech));
            assert!(out.iter().all(|s| s.is_finite()));
        }
        assert_eq!(ALLOCATIONS.get(), before);
        rnnoise_destroy(state);
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[test]
fn run_time_detection_picks_the_best_kernels() {
    let expected = if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        2
    } else {
        i32::from(is_x86_feature_detected!("sse4.1"))
    };
    // SAFETY: reads CPUID only.
    assert_eq!(unsafe { rnn_select_arch() }, expected);
}
