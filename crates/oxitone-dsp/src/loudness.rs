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
}
