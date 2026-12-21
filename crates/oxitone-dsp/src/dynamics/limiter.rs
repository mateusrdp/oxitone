//! A brickwall limiter with lookahead, on the core's detector, sliding
//! maximum and ballistics (D92).
//!
//! For each sample the detector gives the reduction that would bring it to
//! the ceiling. Three steps turn that into the gain for the delayed audio:
//! the largest reduction of a sliding window, a release, and the mean over
//! the same window. Every value in the mean already covers the sample the
//! gain is applied to, so the gain has fallen far enough when a peak leaves
//! the delay line, and it gets there as a ramp.
//!
//! One [`Limiter`] delays all channels by the same lookahead and holds a gain
//! per linked group of channels.

use multiversion::multiversion;

use super::fastmath::power_to_db;
use super::true_peak::{self, TruePeak};
use super::window::{MovingAverage, SlidingMax};
use super::{AttackOn, BLOCK, Ballistics, Envelope, LookaheadDelay, delay, detector, to_linear};

/// Longest lookahead the delay line is sized for, in milliseconds.
pub const MAX_LOOKAHEAD_MS: usize = 5;
/// The gain aims this far under the ceiling, more than the error of the fast
/// logarithm and exponential, so the clamp only ever absorbs rounding.
const MARGIN_DB: f32 = 0.002;
/// More reduction than any signal needs; bounds a non-finite input.
const MAX_REDUCTION_DB: f32 = 200.0;
/// Without lookahead the gain cannot be there in time; it follows this fast
/// and the clamp takes what is left.
const ZERO_LOOKAHEAD_ATTACK_S: f32 = 1e-4;
/// Auto release: the quick stage recovers from a single peak; the slow one
/// charges only when peaks keep coming, and then holds the gain steadier.
const AUTO_FAST_RELEASE_S: f32 = 0.04;
const AUTO_SLOW_ATTACK_S: f32 = 0.2;
const AUTO_SLOW_RELEASE_S: f32 = 0.8;
/// With true peak, samples on each side of a peak that get its gain too: the
/// values between samples come from their neighbours.
const TRUE_PEAK_HOLD: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimiterParams {
    /// No output sample exceeds this level, in dBFS.
    pub ceiling_db: f32,
    /// Release time constant; unused with `auto_release`.
    pub release_s: f32,
    /// Release that adapts to how dense the peaks are.
    pub auto_release: bool,
    /// Also hold the signal between the samples under the ceiling. Needs a
    /// lookahead longer than the interpolator's delay.
    pub true_peak: bool,
}

/// Levels of the last [`Limiter::process`] call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimiterLevels {
    /// Largest level the detectors saw, in dBFS.
    pub input_db: f32,
    /// Largest reduction applied, as a gain in dB (zero or below).
    pub gain_db: f32,
    /// Largest output sample of the limited channels, in dBFS.
    pub output_db: f32,
}

pub struct Limiter {
    delay: LookaheadDelay,
    lookahead: usize,
    stages: Box<[Stage]>,
    levels: LimiterLevels,
}

impl Limiter {
    /// Frames of lookahead the delay can hold at most.
    pub const MAX_LOOKAHEAD: usize = delay::frames_for(MAX_LOOKAHEAD_MS);

    /// A limiter over a table of `channels` buffers that delays all of them
    /// by `lookahead` frames and limits each of `groups` (its channels and
    /// settings) with a gain of its own. Allocates everything it needs.
    pub fn new<'a>(
        sample_rate: f32,
        channels: usize,
        lookahead: usize,
        groups: impl IntoIterator<Item = (&'a [usize], LimiterParams)>,
    ) -> Self {
        let lookahead = lookahead.min(Self::MAX_LOOKAHEAD);
        let mut delay = LookaheadDelay::new(channels, Self::MAX_LOOKAHEAD);
        delay.set_delay(lookahead);
        Limiter {
            delay,
            lookahead,
            stages: groups
                .into_iter()
                .map(|(members, params)| Stage::new(sample_rate, lookahead, members, params))
                .collect(),
            levels: LimiterLevels {
                input_db: power_to_db(0.0),
                gain_db: 0.0,
                output_db: power_to_db(0.0),
            },
        }
    }

    /// Frames of delay added.
    pub fn latency(&self) -> usize {
        self.lookahead
    }

    pub fn levels(&self) -> LimiterLevels {
        self.levels
    }

    /// Takes over the release state of the limiter this one replaces, group
    /// by group, so a new setting does not let the gain spring back.
    pub fn inherit(&mut self, previous: &Limiter) {
        for stage in &mut self.stages {
            let Some(first) = stage.members.first() else {
                continue;
            };
            if let Some(old) = previous.stages.iter().find(|s| s.members.contains(first)) {
                stage.envelope = old.envelope;
                stage.slow_envelope = old.slow_envelope;
            }
        }
    }

    /// Limits the channels in place: one slice per channel, all of the same
    /// length. Never allocates or blocks.
    pub fn process(&mut self, buffers: &mut [&mut [f32]]) {
        if self.stages.is_empty() {
            return;
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        let (mut input, mut gain, mut output) = (0.0f32, 0.0f32, 0.0f32);
        let mut start = 0;
        while start < frames {
            let n = BLOCK.min(frames - start);
            for stage in &mut self.stages {
                let (peak, lowest) = stage.compute_gains(buffers, start, n);
                input = input.max(peak);
                gain = gain.min(lowest);
            }
            self.delay.process_range(buffers, start, n);
            for stage in &self.stages {
                for &c in &stage.members {
                    let samples = &mut buffers[c][start..start + n];
                    output = output.max(if stage.unity {
                        largest(samples)
                    } else {
                        apply(samples, &stage.gain[..n], stage.ceiling)
                    });
                }
            }
            start += n;
        }
        self.levels = LimiterLevels {
            input_db: power_to_db(input * input),
            gain_db: gain,
            output_db: power_to_db(output * output),
        };
    }
}

/// The gain computer of one linked group of channels.
struct Stage {
    members: Box<[usize]>,
    ceiling: f32,
    /// Level the gain brings peaks to, in dB and linear.
    target_db: f32,
    target: f32,
    true_peak: Option<TruePeak>,
    held: SlidingMax,
    mean: MovingAverage,
    ballistics: Ballistics,
    slow_ballistics: Option<Ballistics>,
    envelope: Envelope,
    slow_envelope: Envelope,
    /// Whether the last block's gain was 0 dB throughout.
    unity: bool,
    gain: [f32; BLOCK],
}

impl Stage {
    fn new(sample_rate: f32, lookahead: usize, members: &[usize], params: LimiterParams) -> Self {
        // The detector's delay and the hold around a peak come out of the
        // lookahead, so true peak does not change the latency.
        let overhead = true_peak::DELAY + TRUE_PEAK_HOLD;
        let true_peak = params.true_peak && lookahead >= overhead;
        let (span, hold) = if true_peak {
            (lookahead - overhead, TRUE_PEAK_HOLD)
        } else {
            (lookahead, 0)
        };
        let window = span + 1 + 2 * hold;
        let mut held = SlidingMax::new(window);
        held.set_window(window);
        let attack = if lookahead == 0 {
            ZERO_LOOKAHEAD_ATTACK_S
        } else {
            0.0
        };
        let ballistics = |attack_s, release_s| {
            Ballistics::new(attack_s, release_s, sample_rate, AttackOn::FallingGain)
        };
        let target_db = params.ceiling_db - MARGIN_DB;
        // Exact, not the fast exponential: the ceiling is a promise.
        let linear = |db: f32| 10f32.powf(db / 20.0);
        Stage {
            members: members.into(),
            ceiling: linear(params.ceiling_db),
            target_db,
            target: linear(target_db),
            true_peak: true_peak.then(|| TruePeak::new(members.len())),
            held,
            mean: MovingAverage::new(span + 1),
            ballistics: ballistics(
                attack,
                if params.auto_release {
                    AUTO_FAST_RELEASE_S
                } else {
                    params.release_s
                },
            ),
            slow_ballistics: params
                .auto_release
                .then(|| ballistics(AUTO_SLOW_ATTACK_S, AUTO_SLOW_RELEASE_S)),
            envelope: Envelope::default(),
            slow_envelope: Envelope::default(),
            unity: true,
            gain: [0.0; BLOCK],
        }
    }

    fn is_at_rest(&self) -> bool {
        self.envelope.gain_db() == 0.0 && self.slow_envelope.gain_db() == 0.0 && self.mean.is_zero()
    }

    /// Fills `gain` for frames `start..start + n` of the input and returns
    /// the block's largest detected magnitude and lowest gain in dB.
    fn compute_gains(&mut self, buffers: &[&mut [f32]], start: usize, n: usize) -> (f32, f32) {
        let mut magnitude = [0.0; BLOCK];
        let magnitude = &mut magnitude[..n];
        match &mut self.true_peak {
            Some(detector) => {
                detector.linked_magnitude(buffers, &self.members, start, magnitude);
            }
            None => {
                detector::linked_magnitude(buffers, &self.members, start, None, &mut [], magnitude)
            }
        }
        let peak = largest(magnitude);
        // The common case: nothing over the ceiling and no release under way.
        // Then every step below would give 0 dB, so none of them runs.
        self.unity = peak <= self.target && self.is_at_rest();
        if self.unity {
            self.held.clear();
            return (peak, 0.0);
        }
        let mut lowest = 0.0f32;
        for (&level, out) in magnitude.iter().zip(&mut self.gain[..n]) {
            // Most samples are under the ceiling and need no logarithm.
            let reduction = if level > self.target {
                (power_to_db(level * level) - self.target_db).min(MAX_REDUCTION_DB)
            } else {
                0.0
            };
            let wanted = -self.held.push(reduction);
            let mut gain_db = self.envelope.step(&self.ballistics, wanted);
            if let Some(slow) = &self.slow_ballistics {
                gain_db = gain_db.min(self.slow_envelope.step(slow, wanted));
            }
            *out = self.mean.push(gain_db);
            lowest = lowest.min(*out);
        }
        self.unity = lowest == 0.0;
        if !self.unity {
            to_linear(&mut self.gain[..n]);
        }
        (peak, lowest)
    }
}

/// Applies the gain, holds the result to the ceiling and returns its peak.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn apply(samples: &mut [f32], gain: &[f32], ceiling: f32) -> f32 {
    let mut peak = 0.0f32;
    for (s, g) in samples.iter_mut().zip(gain) {
        *s = (*s * g).clamp(-ceiling, ceiling);
        peak = peak.max(s.abs());
    }
    peak
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn largest(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clamp must not be what holds the ceiling: the gain alone does.
    #[test]
    fn the_gain_alone_keeps_every_sample_under_the_ceiling() {
        let params = LimiterParams {
            ceiling_db: -1.0,
            release_s: 0.05,
            auto_release: false,
            true_peak: false,
        };
        let ceiling = 10f32.powf(params.ceiling_db / 20.0);
        for lookahead in [1, 96, 240, Limiter::MAX_LOOKAHEAD] {
            let mut stage = Stage::new(48_000.0, lookahead, &[0], params);
            let mut state = 7u32;
            let input: Vec<f32> = (0..40_000)
                .map(|i| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let r = (state >> 8) as f32 / (1 << 23) as f32 - 1.0;
                    match (i / 511) % 4 {
                        0 => r * 0.2,
                        1 => r.signum() * 4.0,
                        2 => r * 2.0,
                        _ if i % 1000 == 0 => 8.0,
                        _ => 0.0,
                    }
                })
                .collect();
            let mut data = input.clone();
            for (block, chunk) in data.chunks_mut(BLOCK).enumerate() {
                let buffers: &[&mut [f32]] = &[chunk];
                stage.compute_gains(buffers, 0, buffers[0].len());
                let n = buffers[0].len();
                for i in 0..n {
                    let Some(at) = (block * BLOCK + i).checked_sub(lookahead) else {
                        continue;
                    };
                    let gain = if stage.unity { 1.0 } else { stage.gain[i] };
                    let out = input[at].abs() * gain;
                    assert!(out <= ceiling, "lookahead {lookahead}: {out} at {at}");
                }
            }
        }
    }
}
