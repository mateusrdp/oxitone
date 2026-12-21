//! Level detection across a linked group of channels: an optional
//! high-pass in the sidechain, the largest magnitude over the detecting
//! channels at each sample, then peak or RMS.

use multiversion::multiversion;

use crate::biquad::{BiquadSpec, Coefficients, FilterKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectorMode {
    /// The linked magnitude itself: fast, for limiting and gating.
    Peak,
    /// Mean square of the linked magnitude over a short window: follows
    /// loudness more than single peaks, for compression.
    Rms,
}

/// Second-order Butterworth high-pass in `f32`, direct form II transposed.
/// It only shapes what the detector sees, never the audio, so a change of
/// frequency needs no crossfade: the gain smoothing hides any transient.
#[derive(Debug, Clone, Copy)]
pub struct HighPass {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl HighPass {
    pub fn design(freq: f32, sample_rate: f32) -> Self {
        let c = Coefficients::design(
            &BiquadSpec {
                kind: FilterKind::HighPass,
                freq: f64::from(freq),
                gain_db: 0.0,
                q: std::f64::consts::FRAC_1_SQRT_2,
            },
            f64::from(sample_rate),
        );
        HighPass {
            b0: c.b0 as f32,
            b1: c.b1 as f32,
            b2: c.b2 as f32,
            a1: c.a1 as f32,
            a2: c.a2 as f32,
        }
    }
}

/// Per-channel state of the sidechain high-pass.
#[derive(Debug, Clone, Copy, Default)]
pub struct HighPassState {
    z1: f32,
    z2: f32,
}

impl HighPassState {
    /// Forgets the history if a non-finite sample has entered it.
    pub fn reset_if_not_finite(&mut self) {
        if !(self.z1.is_finite() && self.z2.is_finite()) {
            *self = HighPassState::default();
        }
    }
}

/// `out[i]` = the largest `|x|` at frame `start + i` over `channels` of
/// `buffers`, each first passed through `filter` if there is one (`state`
/// has an entry per channel of `buffers`).
pub fn linked_magnitude(
    buffers: &[&mut [f32]],
    channels: &[usize],
    start: usize,
    filter: Option<&HighPass>,
    state: &mut [HighPassState],
    out: &mut [f32],
) {
    out.fill(0.0);
    let n = out.len();
    for &c in channels {
        let input = &buffers[c][start..start + n];
        match filter {
            None => max_abs(out, input),
            Some(f) => {
                let s = &mut state[c];
                for (o, &x) in out.iter_mut().zip(input) {
                    let y = f.b0 * x + s.z1;
                    s.z1 = f.b1 * x - f.a1 * y + s.z2;
                    s.z2 = f.b2 * x - f.a2 * y;
                    *o = o.max(y.abs());
                }
            }
        }
    }
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn max_abs(out: &mut [f32], input: &[f32]) {
    for (o, &x) in out.iter_mut().zip(input) {
        *o = o.max(x.abs());
    }
}

/// Turns magnitudes into the power the gain computer works on, in place.
///
/// Peak squares each value. RMS smooths the squares with a one-pole filter
/// whose coefficient is `smoothing` (the share of the new square that
/// enters per sample); `mean_square` is its state and survives parameter
/// changes.
pub fn to_power(mode: DetectorMode, smoothing: f32, mean_square: &mut f32, values: &mut [f32]) {
    match mode {
        DetectorMode::Peak => square(values),
        DetectorMode::Rms => {
            let mut ms = *mean_square;
            for v in values.iter_mut() {
                ms += smoothing * (*v * *v - ms);
                *v = ms;
            }
            *mean_square = ms;
        }
    }
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn square(values: &mut [f32]) {
    for v in values.iter_mut() {
        *v *= *v;
    }
}
