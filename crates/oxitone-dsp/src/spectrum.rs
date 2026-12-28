//! Levels of the frequency bands of a stretch of audio, for the visualizer.
//! Runs on the UI thread; it does not allocate after [`Spectrum::set_bands`].

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

/// Frames per transform at 48 kHz. Bins 12 Hz apart still separate the bass,
/// and the 85 ms they need are short enough to look immediate.
const FRAMES_AT_48K: f64 = 4096.0;

/// Bins over which the window spreads a tone, as its power adds up. A band
/// narrower than this is read as if it had this width.
const TONE_WIDTH: f64 = 1.5;

pub struct Spectrum {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    bins: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Power of all bins below each. In double precision, or the treble would
    /// drown in the rounding of a loud bass.
    below: Vec<f64>,
    /// Lower and upper end of each band, in bins.
    bands: Vec<(f64, f64)>,
    bin_hz: f64,
}

impl Spectrum {
    pub fn new(sample_rate: f64) -> Self {
        let frames = (FRAMES_AT_48K * sample_rate / 48_000.0).ceil() as usize;
        let frames = frames.next_power_of_two();
        let fft = RealFftPlanner::new().plan_fft_forward(frames);
        // Hann, scaled so that the power of a full-scale sine adds up to 1.
        let scale = 4.0 / (frames as f64 * TONE_WIDTH.sqrt());
        let window = (0..frames).map(|i| {
            let phase = std::f64::consts::TAU * i as f64 / frames as f64;
            (scale * (0.5 - 0.5 * phase.cos())) as f32
        });
        Spectrum {
            window: window.collect(),
            input: fft.make_input_vec(),
            bins: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            below: vec![0.0; frames / 2 + 2],
            bands: Vec::new(),
            bin_hz: sample_rate / frames as f64,
            fft,
        }
    }

    /// Frames that one transform looks at.
    pub fn frames(&self) -> usize {
        self.window.len()
    }

    /// `count` bands of the same width on a logarithmic scale.
    pub fn set_bands(&mut self, min_freq: f64, max_freq: f64, count: usize) {
        let edge =
            |i: usize| min_freq * (max_freq / min_freq).powf(i as f64 / count as f64) / self.bin_hz;
        let bands = (0..count).map(|i| {
            let (low, high) = (edge(i), edge(i + 1));
            let middle = (low + high) / 2.0;
            let half = ((high - low) / 2.0).max(TONE_WIDTH / 2.0);
            (middle - half, middle + half)
        });
        self.bands = bands.collect();
    }

    /// Whether [`Self::set_bands`] was called for `count` bands.
    pub fn has_bands(&self, count: usize) -> bool {
        self.bands.len() == count
    }

    /// Raises each of `powers` to the power of its band in `audio`, which
    /// gives the sample at each position. A full-scale sine has the power 1.
    pub fn raise(&mut self, audio: impl Fn(usize) -> f32, powers: &mut [f32]) {
        for (i, (input, window)) in self.input.iter_mut().zip(&self.window).enumerate() {
            *input = audio(i) * window;
        }
        let transformed =
            self.fft
                .process_with_scratch(&mut self.input, &mut self.bins, &mut self.scratch);
        debug_assert!(transformed.is_ok(), "the buffers are the transform's own");
        let mut sum = 0.0;
        for (below, bin) in self.below[1..].iter_mut().zip(&self.bins) {
            sum += f64::from(bin.norm_sqr());
            *below = sum;
        }
        for (power, &(low, high)) in powers.iter_mut().zip(&self.bands) {
            let band = self.power_below(high) - self.power_below(low);
            *power = power.max(band as f32);
        }
    }

    /// Power below a position between bins, each of which reaches half a bin
    /// to both sides. Steady across the bands, which are narrower than a bin
    /// in the bass.
    fn power_below(&self, position: f64) -> f64 {
        let last = self.below.len() - 1;
        let position = (position + 0.5).clamp(0.0, last as f64);
        let bin = (position as usize).min(last - 1);
        let (low, high) = (self.below[bin], self.below[bin + 1]);
        low + (high - low) * (position - bin as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANDS: usize = 90;
    const MIN: f64 = 25.0;
    const MAX: f64 = 20_000.0;

    /// Levels in dB of a sine of `amplitude` at `freq`.
    fn levels(rate: f64, freq: f64, amplitude: f64) -> Vec<f32> {
        let mut spectrum = Spectrum::new(rate);
        spectrum.set_bands(MIN, MAX, BANDS);
        let mut powers = vec![0.0; BANDS];
        let step = std::f64::consts::TAU * freq / rate;
        spectrum.raise(
            |i| (amplitude * (step * i as f64).sin()) as f32,
            &mut powers,
        );
        powers.iter().map(|p| 10.0 * p.max(1e-12).log10()).collect()
    }

    #[test]
    fn a_sine_shows_its_level_in_its_band() {
        for rate in [44_100.0, 48_000.0, 192_000.0] {
            for freq in [40.0, 100.0, 1000.0, 9000.0] {
                let levels = levels(rate, freq, 0.5);
                let position = (freq / MIN).ln() / (MAX / MIN).ln() * BANDS as f64;
                let (loudest, level) = levels
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap();
                assert!(
                    (loudest as f64 - position).abs() <= 2.0,
                    "{freq} Hz at {rate}: band {loudest} instead of {position:.1}"
                );
                // A tone on the border of two bands is shared between them.
                assert!(
                    (-9.1..=-5.0).contains(level),
                    "{freq} Hz at {rate}: {level} dB instead of −6"
                );
            }
        }
    }

    #[test]
    fn a_loud_bass_leaves_the_treble_silent() {
        let levels = levels(48_000.0, 60.0, 1.0);
        assert!(levels[BANDS / 2..].iter().all(|&level| level < -90.0));
    }

    #[test]
    fn a_transform_takes_as_long_at_every_rate() {
        assert_eq!(Spectrum::new(44_100.0).frames(), 4096);
        assert_eq!(Spectrum::new(48_000.0).frames(), 4096);
        assert_eq!(Spectrum::new(96_000.0).frames(), 8192);
        assert_eq!(Spectrum::new(192_000.0).frames(), 16_384);
    }
}
