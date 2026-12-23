//! Stem separation with HTDemucs, with six or four stems, on windows of any length.
//!
//! The network runs in an [`Engine`]. The transforms around it are shared, so
//! engines differ only in how they compute the network.

mod burn_engine;
mod calibrate;
mod cards;
mod engines;
mod hops;
mod model;
#[cfg(feature = "onnx")]
mod onnx_engine;
mod plugin;
mod processor;
mod resample;
mod ring;
pub mod selftest;
mod separator;
mod settings;
mod tuning;
mod wake;
pub mod weights;
mod worker;

pub use burn_engine::BurnEngine;
pub use calibrate::PassTimes;
pub use cards::{
    CARD_VARIABLE, Card, CardCheck, CardKind, card_names, card_wish, cards, choose_card,
};
pub use engines::{Engines, cuda_toolkit, prepare_environment};
pub use hops::Hops;
pub use model::Model;
#[cfg(feature = "onnx")]
pub use onnx_engine::OnnxEngine;
pub use plugin::{Notice, Removal, Status, StemHost, StemSettings, StemsPlugin};
pub use processor::{Amounts, Link, Pair, StemProcessor};
pub use separator::{Engine, FREQ_BINS, Separator, Spectrum, StemAudio, frames_for};
pub use settings::{
    EngineKind, EngineSpec, PASS_SHARE, SHIFT_RANGE, Settings, SettingsError, StreamFormat, Timing,
    WINDOWS, window_s,
};
pub use tuning::{Choice, Tuning};
pub use worker::{Event, Loader, StemRemover, is_engine_thread};

pub const SAMPLE_RATE: u32 = 44_100;

/// The window the model was trained on, in frames.
pub const TRAINED_WINDOW: usize = demucs_core::TRAINING_LENGTH;

/// Every stem there is. Each model's own are the first of these, so a stem has
/// the same number in all of them.
pub const STEMS: [&str; 6] = ["drums", "bass", "other", "vocals", "guitar", "piano"];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the model has not been downloaded")]
    NoModel,
    #[error("the model file is damaged ({0}); delete it to download it again")]
    Weights(String),
    #[error("engine: {0}")]
    Engine(String),
    #[error("CUDA cannot be used: {0}")]
    NoCuda(&'static str),
    #[error("{0} was not found")]
    NoCard(&'static str),
    #[error("the graphics card is out of memory")]
    CardMemory,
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

impl Error {
    /// CubeCL reports by panicking, with the driver's words in the text.
    fn from_panic(text: &str) -> Self {
        let has = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        if has(&["can't allocate buffer", "OUT_OF_MEMORY", "out of memory"]) {
            Self::CardMemory
        } else if has(&["CUDA_ERROR_NO_DEVICE"]) {
            Self::NoCard("an Nvidia card")
        } else if has(&["No possible adapter"]) {
            Self::NoCard("a graphics card with a Vulkan driver")
        } else {
            Self::Engine(text.into())
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod error_tests {
    use super::Error;

    #[test]
    fn panics_become_reasons() {
        let reason = |text| Error::from_panic(text).to_string();
        let full = "called `Result::unwrap()` on an `Err` value: can't allocate buffer of size: 7";
        assert_eq!(reason(full), "the graphics card is out of memory");
        assert!(reason("DriverError(CUDA_ERROR_NO_DEVICE, ..)").contains("Nvidia"));
        assert_eq!(reason("device lost"), "engine: device lost");
    }
}
