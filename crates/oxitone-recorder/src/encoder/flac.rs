//! FLAC, with an encoder in Rust.

use std::fs::File;
use std::io::BufWriter;

use flac_codec::encode::{FlacSampleWriter, Options};
use oxitone_core::ChannelLayout;

use super::{Encoder, Error};
use crate::channels::Mapping;
use crate::quantize::Quantizer;
use crate::settings::Depth;

/// The seek table is written into this space at the end. It has room for a
/// point every 10 s for 10 hours.
const PADDING_BYTES: u32 = 65_536;

pub(super) struct Flac {
    writer: FlacSampleWriter<BufWriter<File>>,
    mapping: Mapping,
    quantizer: Quantizer,
    samples: Vec<i32>,
}

impl Flac {
    pub fn new(
        file: BufWriter<File>,
        rate: u32,
        depth: Depth,
        layout: &ChannelLayout,
    ) -> Result<Self, Error> {
        let (mapping, mask) = Mapping::wave(layout);
        let mut options = Options::default()
            .padding(PADDING_BYTES)
            .expect("a valid size of padding");
        // The format itself only knows one layout for each number of channels.
        if mask != 0 && mapping.channels() > 2 {
            options = options.tag("WAVEFORMATEXTENSIBLE_CHANNEL_MASK", format!("0x{mask:04X}"));
        }
        let channels = mapping.channels() as u8;
        let writer =
            FlacSampleWriter::new(file, options, rate, depth.bits().into(), channels, None)
                .map_err(error)?;
        Ok(Self {
            writer,
            mapping,
            quantizer: Quantizer::new(depth),
            samples: Vec::new(),
        })
    }
}

impl Encoder for Flac {
    fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), Error> {
        self.samples.clear();
        let quantized = samples
            .iter()
            .map(|&sample| self.quantizer.quantize(sample));
        self.samples.extend(quantized);
        self.writer.write(&self.samples).map_err(error)
    }

    fn finish(self: Box<Self>) -> Result<(), Error> {
        self.writer.finalize().map_err(error)
    }
}

fn error(error: flac_codec::Error) -> Error {
    match error {
        flac_codec::Error::Io(e) => Error::Io(e),
        e => Error::Flac(e),
    }
}
