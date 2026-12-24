//! Converts to a rate that a format has. LAME can do it too, but let a 30 kHz
//! tone at 192 kHz through at −17 dB, where it is heard as one of 18 kHz.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _, WindowFunction};

use super::Error;

/// Frames that the resampler takes at once, about.
const CHUNK: usize = 2048;

pub(super) struct Resampler {
    fft: Fft<f32>,
    channels: usize,
    /// Output frames per input frame.
    ratio: f64,
    /// Input that does not fill a chunk yet.
    pending: Vec<f32>,
    frames_in: u64,
    frames_out: u64,
    /// Frames of the resampler's delay still to be left out.
    delay: usize,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Result<Self, Error> {
        let window = WindowFunction::BlackmanHarris2;
        let (from, to) = (from as usize, to as usize);
        let fft = Fft::new_custom(from, to, CHUNK, 1, channels, window, FixedSync::Both)
            .map_err(error)?;
        Ok(Self {
            delay: fft.output_delay(),
            fft,
            channels,
            ratio: to as f64 / from as f64,
            pending: Vec::new(),
            frames_in: 0,
            frames_out: 0,
        })
    }

    /// Replaces `out` with what `samples` complete.
    pub fn process(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<(), Error> {
        out.clear();
        self.frames_in += (samples.len() / self.channels) as u64;
        self.pending.extend_from_slice(samples);
        self.convert(out)
    }

    /// Replaces `out` with the rest, so that the length comes out right.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), Error> {
        out.clear();
        let length = (self.frames_in as f64 * self.ratio).round() as u64;
        while self.frames_out < length {
            let chunk = self.fft.input_frames_next() * self.channels;
            self.pending.resize(chunk, 0.0);
            self.convert(out)?;
        }
        let excess = (self.frames_out - length) as usize * self.channels;
        out.truncate(out.len().saturating_sub(excess));
        Ok(())
    }

    fn convert(&mut self, out: &mut Vec<f32>) -> Result<(), Error> {
        let (frames_in, frames_out) = (self.fft.input_frames_next(), self.fft.output_frames_next());
        let chunks = self.pending.chunks_exact(frames_in * self.channels);
        let rest = chunks.remainder().len();
        for chunk in chunks {
            let first = out.len();
            out.resize(first + frames_out * self.channels, 0.0);
            let input = InterleavedSlice::new(chunk, self.channels, frames_in).map_err(error)?;
            let mut output =
                InterleavedSlice::new_mut(&mut out[first..], self.channels, frames_out)
                    .map_err(error)?;
            self.fft
                .process_into_buffer(&input, &mut output, None)
                .map_err(error)?;
            let skipped = self.delay.min(frames_out);
            out.drain(first..first + skipped * self.channels);
            self.delay -= skipped;
            self.frames_out += (frames_out - skipped) as u64;
        }
        self.pending.drain(..self.pending.len() - rest);
        Ok(())
    }
}

fn error(error: impl std::fmt::Display) -> Error {
    Error::Resample(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stereo tone, converted in uneven pieces.
    fn convert(from: u32, to: u32, hz: f64, frames: usize) -> Vec<f32> {
        let tone: Vec<f32> = (0..frames).flat_map(|n| [sine(hz, from, n); 2]).collect();
        let mut resampler = Resampler::new(from, to, 2).unwrap();
        let (mut result, mut out) = (Vec::new(), Vec::new());
        for piece in tone.chunks(2 * 1000) {
            resampler.process(piece, &mut out).unwrap();
            result.extend_from_slice(&out);
        }
        resampler.finish(&mut out).unwrap();
        result.extend_from_slice(&out);
        result
    }

    fn sine(hz: f64, rate: u32, n: usize) -> f32 {
        (n as f64 * hz / f64::from(rate) * std::f64::consts::TAU).sin() as f32
    }

    #[test]
    fn a_tone_keeps_its_place_and_length() {
        for (from, to) in [
            (96_000, 48_000),
            (88_200, 44_100),
            (192_000, 48_000),
            (16_000, 48_000),
        ] {
            let frames = from as usize / 2 + 3;
            let result = convert(from, to, 1000.0, frames);
            let length = (frames as f64 * f64::from(to) / f64::from(from)).round() as usize;
            assert_eq!(result.len(), 2 * length, "{from} to {to}");
            for n in length / 4..length * 3 / 4 {
                let expected = sine(1000.0, to, n);
                assert!(
                    (result[2 * n] - expected).abs() < 1e-3,
                    "{from} to {to}, {n}"
                );
                assert_eq!(result[2 * n], result[2 * n + 1]);
            }
        }
    }

    #[test]
    fn what_the_new_rate_cannot_hold_is_gone() {
        let result = convert(192_000, 48_000, 30_000.0, 96_000);
        let inside = &result[result.len() / 4..result.len() * 3 / 4];
        assert!(inside.iter().all(|sample| sample.abs() < 1e-4));
    }
}
