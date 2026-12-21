//! The largest magnitude of a signal between its samples, from a 4× polyphase
//! interpolator (a Hann-windowed sinc).

use multiversion::multiversion;

use super::BLOCK;

/// Samples each interpolated value is computed from.
const TAPS: usize = 16;
/// Frames the detector's answer is behind: it looks at the sample that many
/// back, which has as many neighbours on each side.
pub const DELAY: usize = TAPS / 2;
/// The points between two samples (the samples themselves need no filter).
const PHASES: usize = 3;

pub struct TruePeak {
    coefficients: [[f32; TAPS]; PHASES],
    /// The last `TAPS - 1` samples of each channel.
    history: Box<[[f32; TAPS - 1]]>,
}

impl TruePeak {
    pub fn new(channels: usize) -> Self {
        TruePeak {
            coefficients: std::array::from_fn(|phase| {
                coefficients((phase + 1) as f64 / (PHASES + 1) as f64)
            }),
            history: vec![[0.0; TAPS - 1]; channels].into_boxed_slice(),
        }
    }

    /// `out[i]` = the largest magnitude, over `channels` of `buffers`, of the
    /// sample [`DELAY`] frames before frame `start + i` and of the signal
    /// from there to the next sample. At most [`BLOCK`] frames.
    pub fn linked_magnitude(
        &mut self,
        buffers: &[&mut [f32]],
        channels: &[usize],
        start: usize,
        out: &mut [f32],
    ) {
        let n = out.len();
        out.fill(0.0);
        for (&c, history) in channels.iter().zip(&mut self.history) {
            let mut signal = [0.0; TAPS - 1 + BLOCK];
            signal[..TAPS - 1].copy_from_slice(history);
            signal[TAPS - 1..TAPS - 1 + n].copy_from_slice(&buffers[c][start..start + n]);
            history.copy_from_slice(&signal[n..n + TAPS - 1]);
            peaks(&signal, &self.coefficients, out);
        }
    }
}

/// Weights for the point `fraction` of the way from tap `DELAY - 1` to the
/// next, scaled to pass a constant unchanged.
fn coefficients(fraction: f64) -> [f32; TAPS] {
    let weights: [f64; TAPS] = std::array::from_fn(|tap| {
        let distance = (DELAY - 1) as f64 + fraction - tap as f64;
        let angle = std::f64::consts::PI * distance;
        let window = 0.5 + 0.5 * (angle / DELAY as f64).cos();
        angle.sin() / angle * window
    });
    let sum: f64 = weights.iter().sum();
    weights.map(|w| (w / sum) as f32)
}

/// Raises `out` to the peaks of one channel. `signal` holds `TAPS - 1`
/// earlier samples and then the block.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn peaks(signal: &[f32], coefficients: &[[f32; TAPS]; PHASES], out: &mut [f32]) {
    let n = out.len();
    for (o, &x) in out.iter_mut().zip(&signal[DELAY - 1..]) {
        *o = o.max(x.abs());
    }
    for phase in coefficients {
        // One tap at a time over the whole block, which vectorizes.
        let mut sum = [0.0f32; BLOCK];
        for (tap, &c) in phase.iter().enumerate() {
            for (s, &x) in sum[..n].iter_mut().zip(&signal[tap..]) {
                *s += c * x;
            }
        }
        for (o, s) in out.iter_mut().zip(&sum) {
            *o = o.max(s.abs());
        }
    }
}
