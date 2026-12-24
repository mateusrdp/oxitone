//! The file formats. Everything here runs on the worker's thread.

mod flac;
mod mp3;
mod resample;
mod vorbis;
mod wav;

use std::fs::File;
use std::io::{self, BufWriter};

use oxitone_core::ChannelLayout;

use crate::channels::Mapping;
use crate::settings::{Format, RecorderSettings};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{format} files hold up to {most} channels, and there are {channels}. Choose WAV.")]
    TooManyChannels {
        format: &'static str,
        most: usize,
        channels: usize,
    },
    #[error("the FLAC encoder failed: {0}")]
    Flac(flac_codec::Error),
    #[error("the MP3 encoder failed: {0}")]
    Mp3(String),
    #[error("cannot convert to the file's rate: {0}")]
    Resample(String),
    #[error("the Vorbis encoder failed: {0}")]
    Vorbis(vorbis_rs::VorbisError),
}

/// Writes one file. Dropped without [`Encoder::finish`], it leaves what was
/// written so far, which players can still read.
pub(crate) trait Encoder {
    /// How the frames given to `write` are made.
    fn mapping(&self) -> &Mapping;

    /// Appends whole frames, interleaved.
    fn write(&mut self, samples: &[f32]) -> Result<(), Error>;

    /// Completes the file.
    fn finish(self: Box<Self>) -> Result<(), Error>;
}

/// Whether the format can hold the layout.
pub(crate) fn check(format: Format, layout: &ChannelLayout) -> Result<(), Error> {
    let (format, most) = match format {
        Format::Flac => ("FLAC", 8),
        Format::Ogg => ("Ogg Vorbis", 255),
        // MP3 gets a stereo mix.
        Format::Wav | Format::Mp3 => return Ok(()),
    };
    let channels = layout.channels();
    if channels > most {
        return Err(Error::TooManyChannels {
            format,
            most,
            channels,
        });
    }
    Ok(())
}

pub(crate) fn open(
    file: BufWriter<File>,
    settings: &RecorderSettings,
    rate: u32,
    layout: &ChannelLayout,
) -> Result<Box<dyn Encoder>, Error> {
    let depth = settings.effective_depth();
    Ok(match settings.format {
        Format::Wav => Box::new(wav::Wav::new(file, rate, depth, layout)?),
        Format::Flac => Box::new(flac::Flac::new(file, rate, depth, layout)?),
        Format::Mp3 => Box::new(mp3::Mp3::new(file, rate, settings.bitrate, layout)?),
        Format::Ogg => Box::new(vorbis::Vorbis::new(file, rate, settings.bitrate, layout)?),
    })
}
