//! MP3 at a constant bit rate, with LAME.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::num::NonZeroU32;

use mp3lame_encoder::{Builder, FlushGap, InterleavedPcm, MonoPcm, Quality};
use oxitone_core::ChannelLayout;

use super::resample::Resampler;
use super::{Encoder, Error};
use crate::channels::Mapping;
use crate::settings::Bitrate;

/// What LAME asks for on top of 5/4 of the samples.
const SPARE_BYTES: usize = 7200;

pub(super) struct Mp3 {
    file: BufWriter<File>,
    lame: mp3lame_encoder::Encoder,
    mapping: Mapping,
    /// For the rates that MP3 does not have.
    resampler: Option<Resampler>,
    resampled: Vec<f32>,
    bytes: Vec<u8>,
}

impl Mp3 {
    pub fn new(
        file: BufWriter<File>,
        rate: u32,
        bitrate: Bitrate,
        layout: &ChannelLayout,
    ) -> Result<Self, Error> {
        let mapping = Mapping::stereo(layout);
        let file_rate = file_rate(rate);
        let resampler = (file_rate != rate)
            .then(|| Resampler::new(rate, file_rate, mapping.channels()))
            .transpose()?;
        let lame = Builder::new()
            .ok_or_else(|| Error::Mp3("out of memory".into()))?
            .with_num_channels(mapping.channels() as u8)
            .and_then(|lame| lame.with_sample_rate(file_rate))
            // LAME would pick a lower one for some bit rates.
            .and_then(|lame| lame.with_output_sample_rate(NonZeroU32::new(file_rate)))
            .and_then(|lame| lame.with_brate(lame_bitrate(bitrate)))
            .and_then(|lame| lame.with_quality(Quality::NearBest))
            .and_then(Builder::build)
            .map_err(|e| Error::Mp3(e.to_string()))?;
        Ok(Self {
            file,
            lame,
            mapping,
            resampler,
            resampled: Vec::new(),
            bytes: Vec::new(),
        })
    }
}

/// Encodes whole frames and appends them to the file.
fn encode(
    lame: &mut mp3lame_encoder::Encoder,
    samples: &[f32],
    bytes: &mut Vec<u8>,
    file: &mut impl Write,
) -> Result<(), Error> {
    bytes.clear();
    bytes.reserve(samples.len() * 5 / 4 + SPARE_BYTES);
    let encoded = match lame.num_channels() {
        1 => lame.encode_to_vec(MonoPcm(samples), bytes),
        _ => lame.encode_to_vec(InterleavedPcm(samples), bytes),
    };
    encoded.map_err(|e| Error::Mp3(e.to_string()))?;
    Ok(file.write_all(bytes)?)
}

impl Encoder for Mp3 {
    fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), Error> {
        let samples = match &mut self.resampler {
            Some(resampler) => {
                resampler.process(samples, &mut self.resampled)?;
                &self.resampled
            }
            None => samples,
        };
        encode(&mut self.lame, samples, &mut self.bytes, &mut self.file)
    }

    fn finish(mut self: Box<Self>) -> Result<(), Error> {
        if let Some(resampler) = &mut self.resampler {
            resampler.finish(&mut self.resampled)?;
            encode(
                &mut self.lame,
                &self.resampled,
                &mut self.bytes,
                &mut self.file,
            )?;
        }
        self.bytes.clear();
        self.bytes.reserve(SPARE_BYTES);
        // The other flush leaves out the samples of the last frame.
        self.lame
            .flush_to_vec::<FlushGap>(&mut self.bytes)
            .map_err(|e| Error::Mp3(e.to_string()))?;
        self.file.write_all(&self.bytes)?;
        // LAME left the first frame empty for this one, which holds the length
        // and the padding that players cut off.
        self.bytes.clear();
        self.bytes.reserve(self.lame.lame_tag_size());
        if self.lame.lame_tag_encode_to_vec(&mut self.bytes).is_some() {
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&self.bytes)?;
        }
        Ok(self.file.flush()?)
    }
}

/// The pipeline's rate if MP3 has it, or the one that is simplest to convert
/// to. Lower ones exist, but not at these bit rates.
fn file_rate(rate: u32) -> u32 {
    match rate {
        32_000 | 44_100 | 48_000 => rate,
        _ if rate.is_multiple_of(11_025) => 44_100,
        _ => 48_000,
    }
}

fn lame_bitrate(bitrate: Bitrate) -> mp3lame_encoder::Bitrate {
    match bitrate {
        Bitrate::Kbps128 => mp3lame_encoder::Bitrate::Kbps128,
        Bitrate::Kbps192 => mp3lame_encoder::Bitrate::Kbps192,
        Bitrate::Kbps256 => mp3lame_encoder::Bitrate::Kbps256,
        Bitrate::Kbps320 => mp3lame_encoder::Bitrate::Kbps320,
    }
}
