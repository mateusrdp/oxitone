//! Records what passes through the output pipeline to a WAV, FLAC, MP3 or Ogg
//! Vorbis file.
//!
//! The audio thread copies each block into a ring (`take`) and wakes a worker a
//! few times a second. The worker (`worker`) encodes and writes, so a slow disk
//! never reaches the audio. [`Recorder`] outlives the chains, so a recording
//! goes on when one replaces another.

mod channels;
mod encoder;
mod limit;
mod plugin;
mod quantize;
mod recorder;
mod settings;
mod take;
mod worker;

pub use encoder::Error;
pub use plugin::RecorderPlugin;
pub use recorder::{Recorder, Status};
pub use settings::{Bitrate, Depth, Format, RecorderSettings};
pub use worker::Progress;
