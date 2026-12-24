//! WAV, and RF64 (EBU Tech 3306) once the sizes no longer fit into 32 bits.
//!
//! UNTESTED: a whole file beyond 4 GiB.
//! - Done: the header moves its sizes to `ds64`.
//! - Known: that header has the right fields in the right places.
//! - Unknown: which players and editors open such a file.
//! - Left: record 4 hours of floating point stereo and open it.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};

use oxitone_core::ChannelLayout;

use super::{Encoder, Error};
use crate::channels::Mapping;
use crate::quantize::Quantizer;
use crate::settings::Depth;

const HEADER_BYTES: u64 = 116;
/// A size that is unknown or in the `ds64` chunk.
const NO_SIZE: u32 = u32::MAX;
/// The rest of the sample format's GUID, after its number.
const GUID_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];

pub(super) struct Wav {
    file: BufWriter<File>,
    spec: Spec,
    mapping: Mapping,
    quantizer: Quantizer,
    data_bytes: u64,
    bytes: Vec<u8>,
}

struct Spec {
    rate: u32,
    depth: Depth,
    channels: u16,
    mask: u32,
}

impl Wav {
    pub fn new(
        mut file: BufWriter<File>,
        rate: u32,
        depth: Depth,
        layout: &ChannelLayout,
    ) -> Result<Self, Error> {
        let (mapping, mask) = Mapping::wave(layout);
        let spec = Spec {
            rate,
            depth,
            channels: mapping.channels() as u16,
            mask,
        };
        // Readers take an unknown size as "up to the end of the file", so a
        // recording that a crash cut off can be played.
        file.write_all(&spec.header(None))?;
        Ok(Self {
            file,
            spec,
            mapping,
            quantizer: Quantizer::new(depth),
            data_bytes: 0,
            bytes: Vec::new(),
        })
    }
}

impl Encoder for Wav {
    fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), Error> {
        self.bytes.clear();
        if self.spec.depth == Depth::Float32 {
            let bytes = samples.iter().flat_map(|sample| sample.to_le_bytes());
            self.bytes.extend(bytes);
        } else {
            let sample_bytes = usize::from(self.spec.depth.bits() / 8);
            for &sample in samples {
                let value = self.quantizer.quantize(sample).to_le_bytes();
                self.bytes.extend_from_slice(&value[..sample_bytes]);
            }
        }
        self.file.write_all(&self.bytes)?;
        self.data_bytes += self.bytes.len() as u64;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), Error> {
        if !self.data_bytes.is_multiple_of(2) {
            self.file.write_all(&[0])?;
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .write_all(&self.spec.header(Some(self.data_bytes)))?;
        Ok(self.file.flush()?)
    }
}

impl Spec {
    /// Of the same length for every size: `JUNK` keeps the place of `ds64`.
    fn header(&self, data_bytes: Option<u64>) -> Vec<u8> {
        let frame_bytes = self.channels * self.depth.bits() / 8;
        let known = data_bytes.unwrap_or_default();
        let riff_bytes = HEADER_BYTES - 8 + known.next_multiple_of(2);
        let frames = known / u64::from(frame_bytes);
        let is_long = riff_bytes >= u64::from(NO_SIZE);
        let short = |size: u64| match data_bytes {
            Some(_) if !is_long => size as u32,
            _ => NO_SIZE,
        };

        let mut header = Vec::with_capacity(HEADER_BYTES as usize);
        header.extend(if is_long { b"RF64" } else { b"RIFF" });
        header.extend(short(riff_bytes).to_le_bytes());
        header.extend(b"WAVE");

        header.extend(if is_long { b"ds64" } else { b"JUNK" });
        header.extend(28u32.to_le_bytes());
        if is_long {
            for size in [riff_bytes, known, frames] {
                header.extend(size.to_le_bytes());
            }
            header.extend(0u32.to_le_bytes());
        } else {
            header.extend([0; 28]);
        }

        header.extend(b"fmt ");
        header.extend(40u32.to_le_bytes());
        // WAVE_FORMAT_EXTENSIBLE, the only one that names the channels.
        header.extend(0xfffeu16.to_le_bytes());
        header.extend(self.channels.to_le_bytes());
        header.extend(self.rate.to_le_bytes());
        header.extend((self.rate * u32::from(frame_bytes)).to_le_bytes());
        header.extend(frame_bytes.to_le_bytes());
        header.extend(self.depth.bits().to_le_bytes());
        header.extend(22u16.to_le_bytes());
        header.extend(self.depth.bits().to_le_bytes());
        header.extend(self.mask.to_le_bytes());
        let sample_format: u16 = if self.depth == Depth::Float32 { 3 } else { 1 };
        header.extend(sample_format.to_le_bytes());
        header.extend(GUID_TAIL);

        header.extend(b"fact");
        header.extend(4u32.to_le_bytes());
        header.extend(short(frames).to_le_bytes());

        header.extend(b"data");
        header.extend(short(known).to_le_bytes());
        debug_assert_eq!(header.len() as u64, HEADER_BYTES);
        header
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beyond_4_gib_the_sizes_move_to_ds64() {
        let spec = Spec {
            rate: 48_000,
            depth: Depth::Int24,
            channels: 2,
            mask: 3,
        };
        let short = spec.header(Some(600));
        assert_eq!((&short[..4], &short[12..16]), (&b"RIFF"[..], &b"JUNK"[..]));
        assert_eq!(short[112..], 600u32.to_le_bytes());

        let data = 6 * 1_000_000_000u64;
        let long = spec.header(Some(data));
        assert_eq!(long.len(), short.len());
        assert_eq!((&long[..4], &long[12..16]), (&b"RF64"[..], &b"ds64"[..]));
        assert_eq!(long[4..8], NO_SIZE.to_le_bytes());
        assert_eq!(long[20..28], (data + 108).to_le_bytes());
        assert_eq!(long[28..36], data.to_le_bytes());
        assert_eq!(long[36..44], 1_000_000_000u64.to_le_bytes());
        assert_eq!(long[112..], NO_SIZE.to_le_bytes());
    }
}
