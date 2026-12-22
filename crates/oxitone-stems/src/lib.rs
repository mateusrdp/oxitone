//! Stem separation with HTDemucs (`htdemucs_6s`) on windows of any length.
//!
//! The network runs in an [`Engine`]. The transforms around it are shared, so
//! engines differ only in how they compute the network.

mod burn_engine;
mod calibrate;
mod engines;
mod hops;
#[cfg(feature = "onnx")]
mod onnx_engine;
mod plugin;
mod processor;
mod resample;
mod ring;
pub mod selftest;
mod separator;
mod settings;
mod wake;
pub mod weights;
mod worker;

pub use burn_engine::BurnEngine;
pub use calibrate::PassTimes;
pub use engines::{Engines, cuda_toolkit, prepare_environment};
pub use hops::{Hops, STEM_CHANNELS};
#[cfg(feature = "onnx")]
pub use onnx_engine::OnnxEngine;
pub use plugin::{Notice, Removal, Status, StemHost, StemSettings, StemsPlugin};
pub use processor::{Amounts, Link, Pair, StemProcessor};
pub use separator::{Engine, FREQ_BINS, Separator, Spectrum, StemAudio, frames_for};
pub use settings::{
    EngineKind, PASS_SHARE, SHIFT_RANGE, Settings, SettingsError, StreamFormat, Timing, WINDOWS,
};
pub use worker::{Event, Loader, StemRemover, is_engine_thread};

pub const SAMPLE_RATE: u32 = 44_100;

/// The window the model was trained on, in frames.
pub const TRAINED_WINDOW: usize = demucs_core::TRAINING_LENGTH;

/// The model's outputs, in order.
pub const STEMS: [&str; 6] = ["drums", "bass", "other", "vocals", "guitar", "piano"];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the model has not been downloaded")]
    NoModel,
    #[error("weights: {0}")]
    Weights(String),
    #[error("engine: {0}")]
    Engine(String),
    #[error("CUDA cannot be used: {0}")]
    NoCuda(&'static str),
    #[error("ONNX Runtime was not found{0}")]
    NoOnnxRuntime(String),
    #[error("the engine gives wrong results on this machine (error {0:.1e})")]
    SelfTest(f32),
    #[error("resampling: {0}")]
    Resample(String),
    #[error(transparent)]
    Settings(#[from] SettingsError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Demucs(#[from] demucs_core::DemucsError),
}

pub type Result<T> = std::result::Result<T, Error>;
