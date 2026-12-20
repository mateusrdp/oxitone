//! Deterministic pink noise, for measurements that must give the same
//! answer on every run (level compensation, tests).

/// Pink noise from uniform white noise through Paul Kellet's refined
/// filter, which follows a -3 dB per octave slope within about 0.5 dB from
/// 10 Hz to the Nyquist frequency.
#[derive(Debug, Clone)]
pub struct PinkNoise {
    rng: u64,
    poles: [f64; 7],
}

impl PinkNoise {
    pub fn new(seed: u64) -> Self {
        PinkNoise {
            // xorshift64* needs a non-zero state.
            rng: seed | 1,
            poles: [0.0; 7],
        }
    }

    /// Uniform in [-1, 1).
    fn white(&mut self) -> f64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let bits = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        bits as f64 / (1u64 << 52) as f64 - 1.0
    }

    fn next(&mut self) -> f64 {
        let w = self.white();
        let b = &mut self.poles;
        b[0] = 0.99886 * b[0] + w * 0.055_517_9;
        b[1] = 0.99332 * b[1] + w * 0.075_075_9;
        b[2] = 0.96900 * b[2] + w * 0.153_852_0;
        b[3] = 0.86650 * b[3] + w * 0.310_485_6;
        b[4] = 0.55000 * b[4] + w * 0.532_952_2;
        b[5] = -0.7616 * b[5] - w * 0.016_898_0;
        let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115_926;
        pink
    }

    /// Fills `out` with the next samples, scaled so that their RMS is
    /// exactly `rms_dbfs` dB below full scale (a negative number).
    pub fn fill(&mut self, out: &mut [f32], rms_dbfs: f64) {
        let raw: Vec<f64> = (0..out.len()).map(|_| self.next()).collect();
        let mean_square = raw.iter().map(|v| v * v).sum::<f64>() / raw.len().max(1) as f64;
        let scale = 10f64.powf(rms_dbfs / 20.0) / mean_square.sqrt().max(f64::MIN_POSITIVE);
        for (o, v) in out.iter_mut().zip(raw) {
            *o = (v * scale) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::{BiquadSpec, Coefficients, FilterKind};

    const FS: f64 = 48_000.0;

    fn power(x: &[f32]) -> f64 {
        x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64
    }

    fn band_power(x: &[f32], freq: f64) -> f64 {
        let c = Coefficients::design(
            &BiquadSpec {
                kind: FilterKind::BandPass,
                freq,
                gain_db: 0.0,
                // One octave wide.
                q: std::f64::consts::SQRT_2,
            },
            FS,
        );
        let (mut s1, mut s2) = (0.0, 0.0);
        let filtered: Vec<f32> = x
            .iter()
            .map(|&v| {
                let v = f64::from(v);
                let y = c.b0 * v + s1;
                s1 = c.b1 * v - c.a1 * y + s2;
                s2 = c.b2 * v - c.a2 * y;
                y as f32
            })
            .collect();
        power(&filtered)
    }

    #[test]
    fn level_is_exact_and_the_sequence_repeats() {
        let (mut a, mut b) = (vec![0.0; 48_000], vec![0.0; 48_000]);
        PinkNoise::new(7).fill(&mut a, -18.0);
        PinkNoise::new(7).fill(&mut b, -18.0);
        assert_eq!(a, b);
        assert!((10.0 * power(&a).log10() + 18.0).abs() < 1e-4);
    }

    #[test]
    fn power_per_octave_is_flat() {
        let mut x = vec![0.0; 10 * 48_000];
        PinkNoise::new(1).fill(&mut x, -20.0);
        let bands: Vec<f64> = [63.0, 250.0, 1000.0, 4000.0]
            .iter()
            .map(|&f| 10.0 * band_power(&x, f).log10())
            .collect();
        let spread = bands.iter().cloned().fold(f64::MIN, f64::max)
            - bands.iter().cloned().fold(f64::MAX, f64::min);
        assert!(spread < 1.5, "octave bands {bands:?}");
    }
}
