//! Between the stream's rate and the network's 44.1 kHz, on the worker's thread.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};

use crate::{Error, Result};

/// Resamples interleaved audio in whole blocks, or passes it on if the rates
/// are the same.
pub(crate) struct Blocks {
    resampler: Option<Fft<f32>>,
    channels: usize,
    from: usize,
    to: usize,
}

impl Blocks {
    /// `from` frames become `to` frames.
    pub fn new(from: usize, to: usize, channels: usize) -> Result<Self> {
        let resampler = (from != to)
            .then(|| {
                let window = WindowFunction::BlackmanHarris2;
                Fft::new_custom(from, to, from, 1, channels, window, FixedSync::Both)
            })
            .transpose()
            .map_err(error)?;
        if let Some(resampler) = &resampler {
            assert_eq!(
                (
                    resampler.input_frames_next(),
                    resampler.output_frames_next()
                ),
                (from, to),
                "one block at a time"
            );
        }
        Ok(Self {
            resampler,
            channels,
            from,
            to,
        })
    }

    /// Appends the result to `out`. `input` has to be whole blocks.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
        assert_eq!(input.len() % (self.from * self.channels), 0, "whole blocks");
        let Some(resampler) = &mut self.resampler else {
            out.extend_from_slice(input);
            return Ok(());
        };
        for block in input.chunks_exact(self.from * self.channels) {
            let first = out.len();
            out.resize(first + self.to * self.channels, 0.0);
            let input = InterleavedSlice::new(block, self.channels, self.from).map_err(error)?;
            let mut output = InterleavedSlice::new_mut(&mut out[first..], self.channels, self.to)
                .map_err(error)?;
            resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(error)?;
        }
        Ok(())
    }
}

fn error(error: impl std::fmt::Display) -> Error {
    Error::Resample(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// There and back at 48 kHz: the level of a tone after the delay is taken out.
    #[test]
    fn there_and_back_delays_by_one_block_and_keeps_the_audible_range() {
        let mut down = Blocks::new(640, 588, 1).unwrap();
        let mut up = Blocks::new(588, 640, 1).unwrap();
        for (hz, limit) in [
            (100.0, 1e-4),
            (1000.0, 1e-4),
            (10_000.0, 1e-4),
            (18_000.0, 1e-2),
        ] {
            let tone: Vec<f32> = (0..640 * 40)
                .map(|i| (i as f64 * hz / 48_000.0 * std::f64::consts::TAU).sin() as f32)
                .collect();
            let (mut middle, mut back) = (vec![], vec![]);
            down.process(&tone, &mut middle).unwrap();
            up.process(&middle, &mut back).unwrap();
            let worst = (640 * 10..640 * 40)
                .map(|i| (back[i] - tone[i - 640]).abs())
                .fold(0.0, f32::max);
            assert!(worst < limit, "{hz} Hz is off by {worst}");
        }
    }
}
