//! Holds the sum of output and input under full scale. Music is often mastered
//! up to it, so that any voice on top would clip.

use oxitone_dsp::dynamics::{Limiter, LimiterParams};

const CEILING_DB: f32 = -1.0;
const LOOKAHEAD_S: f32 = 0.002;

pub(crate) struct MixLimiter {
    limiter: Limiter,
    planes: Vec<Vec<f32>>,
    /// Frames of the lookahead's delay still to be left out.
    delay: usize,
}

impl MixLimiter {
    /// For the channels of the file, which are all turned down together.
    pub fn new(rate: u32, channels: usize) -> Self {
        let params = LimiterParams {
            ceiling_db: CEILING_DB,
            release_s: 0.1,
            auto_release: true,
            true_peak: false,
        };
        let lookahead = (rate as f32 * LOOKAHEAD_S) as usize;
        let all: Vec<usize> = (0..channels).collect();
        let groups = [(all.as_slice(), params)];
        let limiter = Limiter::new(rate as f32, channels, lookahead, groups);
        Self {
            delay: limiter.latency(),
            limiter,
            planes: vec![Vec::new(); channels],
        }
    }

    /// Replaces interleaved `samples` with those that are finished.
    pub fn process(&mut self, samples: &mut Vec<f32>) {
        let channels = self.planes.len();
        for (channel, plane) in self.planes.iter_mut().enumerate() {
            plane.clear();
            plane.extend(samples.iter().skip(channel).step_by(channels));
        }
        let mut slices: Vec<&mut [f32]> = self.planes.iter_mut().map(Vec::as_mut_slice).collect();
        self.limiter.process(&mut slices);
        let frames = samples.len() / channels;
        let skipped = self.delay.min(frames);
        self.delay -= skipped;
        samples.clear();
        for frame in skipped..frames {
            samples.extend(self.planes.iter().map(|plane| plane[frame]));
        }
    }

    /// Replaces `samples` with the rest.
    pub fn finish(&mut self, samples: &mut Vec<f32>) {
        samples.clear();
        samples.resize(self.limiter.latency() * self.planes.len(), 0.0);
        self.process(samples);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_sums_are_held_and_quiet_ones_pass_in_their_place() {
        let mut limiter = MixLimiter::new(48_000, 2);
        let quiet = |n: usize| (n as f32 * 0.05).sin() * 0.5;
        let input: Vec<f32> = (0..9600)
            .flat_map(|n| match n {
                ..4800 => [quiet(n), -quiet(n)],
                _ => [3.0 * quiet(n), quiet(n)],
            })
            .collect();
        let mut output = Vec::new();
        for piece in input.chunks(2 * 1000) {
            let mut samples = piece.to_vec();
            limiter.process(&mut samples);
            output.extend(samples);
        }
        let mut rest = Vec::new();
        limiter.finish(&mut rest);
        output.extend(rest);
        assert_eq!(output.len(), input.len());
        // Up to where the lookahead sees the loud part.
        for (out, sample) in output.iter().zip(&input[..2 * 4700]) {
            assert!((out - sample).abs() < 1e-6);
        }
        let ceiling = 10f32.powf(CEILING_DB / 20.0);
        assert!(output.iter().all(|sample| sample.abs() <= ceiling));
    }
}
