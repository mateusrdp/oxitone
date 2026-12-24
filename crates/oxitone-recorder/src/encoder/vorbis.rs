//! Ogg Vorbis at a constant quality, with libvorbis and the aoTuV changes.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::{NonZeroU8, NonZeroU32};

use oxitone_core::ChannelLayout;
use vorbis_rs::{
    VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder, VorbisError,
};

use super::{Encoder, Error};
use crate::channels::Mapping;
use crate::settings::Bitrate;

pub(super) struct Vorbis {
    encoder: VorbisEncoder<BufWriter<File>>,
    mapping: Mapping,
    planes: Vec<Vec<f32>>,
}

impl Vorbis {
    pub fn new(
        file: BufWriter<File>,
        rate: u32,
        bitrate: Bitrate,
        layout: &ChannelLayout,
    ) -> Result<Self, Error> {
        let mapping = Mapping::vorbis(layout);
        let rate = NonZeroU32::new(rate).expect("a pipeline has a rate");
        let channels = NonZeroU8::new(mapping.channels() as u8).expect("a pipeline has channels");
        // By quality, because not every rate and layout has a mode for a given
        // bit rate.
        let quality = VorbisBitrateManagementStrategy::QualityVbr {
            target_quality: quality(bitrate),
        };
        let encoder = VorbisEncoderBuilder::new(rate, channels, file)
            .and_then(|mut builder| builder.bitrate_management_strategy(quality).build())
            .map_err(error)?;
        Ok(Self {
            encoder,
            planes: vec![Vec::new(); mapping.channels()],
            mapping,
        })
    }
}

impl Encoder for Vorbis {
    fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), Error> {
        let channels = self.planes.len();
        for (channel, plane) in self.planes.iter_mut().enumerate() {
            plane.clear();
            plane.extend(samples.iter().skip(channel).step_by(channels));
        }
        self.encoder.encode_audio_block(&self.planes).map_err(error)
    }

    fn finish(self: Box<Self>) -> Result<(), Error> {
        let mut file = self.encoder.finish().map_err(error)?;
        Ok(file.flush()?)
    }
}

/// The quality that takes about the bit rate for stereo at 44.1 and 48 kHz.
fn quality(bitrate: Bitrate) -> f32 {
    match bitrate {
        Bitrate::Kbps128 => 0.4,
        Bitrate::Kbps192 => 0.6,
        Bitrate::Kbps256 => 0.8,
        Bitrate::Kbps320 => 0.9,
    }
}

fn error(error: VorbisError) -> Error {
    match error {
        VorbisError::Io(e) => Error::Io(e),
        e => Error::Vorbis(e),
    }
}
