//! Bindings to RNNoise 0.2 (`rnnoise/include/rnnoise.h`), built statically
//! with its default model and x86 run-time CPU detection.
//!
//! Audio is mono, at 48 kHz, in frames of [`FRAME_SIZE`] samples scaled to
//! the 16-bit range.

use core::ffi::{c_float, c_int};

/// Samples per frame, as `rnnoise_get_frame_size` returns it.
pub const FRAME_SIZE: usize = 480;

/// Frames from a sample going into [`rnnoise_process_frame`] to it coming
/// out: the overlap of the analysis window and one frame of lookahead.
pub const DELAY: usize = 2 * FRAME_SIZE;

/// One channel's network and filter state.
#[repr(C)]
pub struct DenoiseState {
    _private: [u8; 0],
}

/// A model loaded at run time; only the embedded one (a null pointer) is
/// used.
#[repr(C)]
pub struct RNNModel {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn rnnoise_get_frame_size() -> c_int;
    /// Returns null if it cannot allocate.
    pub fn rnnoise_create(model: *mut RNNModel) -> *mut DenoiseState;
    /// Resets a state to that of a new one.
    pub fn rnnoise_init(state: *mut DenoiseState, model: *mut RNNModel) -> c_int;
    pub fn rnnoise_destroy(state: *mut DenoiseState);
    /// Denoises one frame and returns the probability that it holds speech.
    pub fn rnnoise_process_frame(
        state: *mut DenoiseState,
        out: *mut c_float,
        input: *const c_float,
    ) -> c_float;
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
unsafe extern "C" {
    /// The kernels run-time detection picks: 0 for SSE2, 1 for SSE4.1,
    /// 2 for AVX2.
    pub fn rnn_select_arch() -> c_int;
}
