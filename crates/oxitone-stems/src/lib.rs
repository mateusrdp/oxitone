//! Stem separation with HTDemucs (`htdemucs_6s`) on windows of any length.
//!
//! The network runs in an [`Engine`]. The transforms around it are shared, so
//! engines differ only in how they compute the network.

mod burn_engine;
#[cfg(feature = "onnx")]
mod onnx_engine;
mod separator;
pub mod weights;

pub use burn_engine::BurnEngine;
#[cfg(feature = "onnx")]
pub use onnx_engine::OnnxEngine;
pub use separator::{Engine, FREQ_BINS, Separator, Spectrum, StemAudio, frames_for};

pub const SAMPLE_RATE: u32 = 44_100;

/// The window the model was trained on, in frames.
pub const TRAINED_WINDOW: usize = demucs_core::TRAINING_LENGTH;

/// The model's outputs, in order.
pub const STEMS: [&str; 6] = ["drums", "bass", "other", "vocals", "guitar", "piano"];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("weights: {0}")]
    Weights(String),
    #[error("engine: {0}")]
    Engine(String),
    #[error(transparent)]
    Demucs(#[from] demucs_core::DemucsError),
}

pub type Result<T> = std::result::Result<T, Error>;
