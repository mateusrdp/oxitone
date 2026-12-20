//! Loudness change of a filter cascade, for level-matching curves.
//!
//! The change is measured on pink noise through ITU-R BS.1770 K-weighting,
//! the weighting behind LUFS: a boost at 3 kHz counts for more than the
//! same boost at 40 Hz, as it does for listeners. A curve whose change is
//! 0 dB alters the tonal balance without making programme material louder
//! or quieter overall.

use crate::biquad::{Coefficients, ResponsePoint};
use crate::response::log_frequencies;

/// Sample rate of the BS.1770 reference coefficients.
const K_RATE: f64 = 48_000.0;
/// BS.1770 K-weighting at 48 kHz: the head-effect high shelf, then the RLB
/// high-pass.
const K_WEIGHTING: [Coefficients; 2] = [
    Coefficients {
        b0: 1.535_124_859_586_97,
        b1: -2.691_696_189_406_38,
        b2: 1.198_392_810_852_85,
        a1: -1.690_659_293_182_41,
        a2: 0.732_480_774_215_85,
    },
    Coefficients {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: -1.990_047_454_833_98,
        a2: 0.990_072_250_366_21,
    },
];
/// Pink noise has equal power per octave, so a log-spaced grid weights
/// every point equally. 1/24 octave resolves the narrowest preset bands.
const GRID_POINTS: usize = 241;
const LOW_HZ: f64 = 20.0;
const HIGH_HZ: f64 = 20_000.0;

/// Loudness change in dB that `stages`, designed for `sample_rate`, apply
/// to pink noise under K-weighting. Negate it to get a level-matching gain.
pub fn loudness_change_db(stages: &[Coefficients], sample_rate: f64) -> f64 {
    let mut freqs = [0.0; GRID_POINTS];
    log_frequencies(LOW_HZ, HIGH_HZ, &mut freqs);
    let (mut weighted, mut reference) = (0.0, 0.0);
    for f in freqs {
        let k_point = ResponsePoint::new(f, K_RATE);
        let k: f64 = K_WEIGHTING
            .iter()
            .map(|c| c.magnitude_squared_at(k_point))
            .product();
        let point = ResponsePoint::new(f, sample_rate);
        let h: f64 = stages
            .iter()
            .map(|c| c.magnitude_squared_at(point))
            .product();
        weighted += k * h;
        reference += k;
    }
    10.0 * (weighted / reference).log10()
}

/// BS.1770 K-weighting as a time-domain filter at any sample rate, for
/// measuring the loudness of a signal that has no closed-form response (a
/// non-linear processor). The stages are the standard's analogue
/// prototypes (head-effect shelf, RLB high-pass) through the bilinear
/// transform; at 48 kHz they equal the coefficients above. The shelf is not
/// an RBJ shelf: the standard's has a different gain split between its
/// poles, and the RLB high-pass keeps an un-normalised numerator.
#[derive(Debug, Clone)]
pub struct KWeighting {
    stages: [Coefficients; 2],
    state: [[f64; 2]; 2],
}

impl KWeighting {
    pub fn new(sample_rate: f64) -> Self {
        let tan = |f: f64| (std::f64::consts::PI * f / sample_rate).tan();

        let (q, gain) = (0.707_175_236_955_419_6, 3.999_843_853_973_347);
        let k = tan(1_681.974_450_955_533);
        let vh = 10f64.powf(gain / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        let shelf = Coefficients {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        };

        let q = 0.500_327_037_323_877_3;
        let k = tan(38.135_470_876_024_44);
        let a0 = 1.0 + k / q + k * k;
        let rlb = Coefficients {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        };
        KWeighting {
            stages: [shelf, rlb],
            state: [[0.0; 2]; 2],
        }
    }

    /// Mean square of the weighted signal over `samples`, continuing from
    /// the filter's state.
    pub fn mean_square(&mut self, samples: &[f32]) -> f64 {
        let mut sum = 0.0;
        for &x in samples {
            let mut v = f64::from(x);
            for (c, s) in self.stages.iter().zip(&mut self.state) {
                let y = c.b0 * v + s[0];
                s[0] = c.b1 * v - c.a1 * y + s[1];
                s[1] = c.b2 * v - c.a2 * y;
                v = y;
            }
            sum += v * v;
        }
        sum / samples.len().max(1) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biquad::{BiquadSpec, FilterKind, db_to_linear};

    const FS: f64 = 48_000.0;

    fn shelf(kind: FilterKind, freq: f64, gain_db: f64) -> Coefficients {
        Coefficients::design(
            &BiquadSpec {
                kind,
                freq,
                gain_db,
                q: 0.7,
            },
            FS,
        )
    }

    #[test]
    fn flat_is_unchanged_and_gain_is_exact() {
        assert!(loudness_change_db(&[], FS).abs() < 1e-12);
        let gain = [Coefficients::gain(db_to_linear(-4.5))];
        assert!((loudness_change_db(&gain, FS) + 4.5).abs() < 1e-9);
    }

    #[test]
    fn treble_counts_more_than_sub_bass() {
        let bass = loudness_change_db(&[shelf(FilterKind::LowShelf, 60.0, 6.0)], FS);
        let treble = loudness_change_db(&[shelf(FilterKind::HighShelf, 4000.0, 6.0)], FS);
        assert!(bass > 0.0 && treble > bass, "bass {bass}, treble {treble}");
    }

    #[test]
    fn independent_of_the_design_rate() {
        let at = |fs| {
            let c = Coefficients::design(
                &BiquadSpec {
                    kind: FilterKind::Bell,
                    freq: 2500.0,
                    gain_db: 4.0,
                    q: 1.0,
                },
                fs,
            );
            loudness_change_db(&[c], fs)
        };
        assert!((at(44_100.0) - at(96_000.0)).abs() < 0.05);
    }

    #[test]
    fn time_domain_weighting_equals_the_standard_coefficients_at_48k() {
        let designed = KWeighting::new(K_RATE).stages;
        for (ours, standard) in designed.iter().zip(&K_WEIGHTING) {
            for (a, b) in [
                (ours.b0, standard.b0),
                (ours.b1, standard.b1),
                (ours.b2, standard.b2),
                (ours.a1, standard.a1),
                (ours.a2, standard.a2),
            ] {
                assert!((a - b).abs() < 1e-9, "{ours:?} against {standard:?}");
            }
        }
    }

    #[test]
    fn weighted_sine_power_follows_the_response() {
        let fs = 44_100.0;
        let mut k = KWeighting::new(fs);
        let tone: Vec<f32> = (0..44_100)
            .map(|n| (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / fs).sin() as f32)
            .collect();
        k.mean_square(&tone[..4410]);
        let measured = 10.0 * (k.mean_square(&tone[4410..]) / 0.5).log10();
        // +0.70 dB at 1 kHz, the offset the standard's loudness formula removes.
        assert!((measured - 0.70).abs() < 0.05, "{measured}");
    }
}
