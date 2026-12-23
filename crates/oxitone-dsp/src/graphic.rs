//! 32-band 1/3-octave graphic equalizer with band-interaction compensation.
//!
//! Neighbouring peaking filters overlap, so setting each filter to its
//! slider value overshoots wherever neighbours push the same way. The
//! designer solves for corrected filter gains so the cascade's magnitude at
//! the band centres (and the midpoints between them) follows the sliders.
//! This is the interaction-matrix method of Välimäki & Liski ("Accurate
//! Cascade Graphic Equalizer", IEEE SPL 2017), extended with a few
//! fixed-Jacobian refinement steps on the true response, which removes the
//! remaining error from the dB response's non-linearity in gain. All of this
//! runs on the control side; the audio thread only sees biquad coefficients.

use crate::biquad::{
    BiquadSpec, Coefficients, FilterKind, MAX_FREQ_RATIO, ResponsePoint, db_to_linear,
    q_for_octave_bandwidth,
};
use crate::linalg::Matrix;

pub const BAND_COUNT: usize = 32;

/// Nominal ISO 266 1/3-octave centres, for labels.
pub const NOMINAL_CENTRES: [f64; BAND_COUNT] = [
    16.0, 20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0,
    400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0,
    6300.0, 8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// Default slider range in dB.
pub const DEFAULT_RANGE_DB: f64 = 12.0;

/// Exact base-10 centre of band `index` (1000 Hz · 10^(k/10)).
pub fn exact_centre(index: usize) -> f64 {
    1000.0 * 10f64.powf((index as f64 - 18.0) / 10.0)
}

/// Largest slider range and preamp, in dB.
pub const MAX_RANGE_DB: f64 = 24.0;

/// User-facing graphic EQ parameters.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct GraphicSettings {
    pub gains_db: [f64; BAND_COUNT],
    pub preamp_db: f64,
    pub range_db: f64,
}

impl Default for GraphicSettings {
    fn default() -> Self {
        GraphicSettings {
            gains_db: [0.0; BAND_COUNT],
            preamp_db: 0.0,
            range_db: DEFAULT_RANGE_DB,
        }
    }
}

impl GraphicSettings {
    /// The settings held to their ranges. The sliders themselves are limited
    /// by [`GraphicSettings::clamped_targets`].
    pub fn clamped(&self) -> Self {
        GraphicSettings {
            preamp_db: self.preamp_db.clamp(-MAX_RANGE_DB, MAX_RANGE_DB),
            range_db: self.range_db.clamp(-MAX_RANGE_DB, MAX_RANGE_DB),
            ..self.clone()
        }
    }

    /// Slider targets clamped to the configured range.
    pub fn clamped_targets(&self) -> [f64; BAND_COUNT] {
        let r = self.range_db.abs();
        self.gains_db.map(|g| g.clamp(-r, r))
    }
}

/// Band filter bandwidth in octaves (digital, see `q_for_octave_bandwidth`).
/// Slightly wider than the 1/3-octave spacing: narrower bands ripple between
/// centres, wider ones can no longer follow jagged slider settings. Chosen
/// with `sweep_parameters` (0.44 oct: 0.01 dB centre error on random
/// sliders, 0.9 dB worst ripple on smooth curves; 1/3 oct ripples 2.1 dB).
pub const BANDWIDTH_OCTAVES: f64 = 0.44;
/// Weight of the midpoint rows relative to the centres. Low, so the fit
/// stays exact at the slider frequencies while still discouraging ripple.
pub const MIDPOINT_WEIGHT: f64 = 0.1;
/// Gain used to linearise each band's dB response (Välimäki & Liski).
const PROTOTYPE_GAIN_DB: f64 = 17.0;
/// Small ridge term; bounds the solution for alternating extreme sliders
/// without measurably affecting ordinary settings.
const RIDGE: f64 = 1e-3;
const REFINEMENT_STEPS: usize = 6;
const CONVERGED_DB: f64 = 1e-3;
/// Corrected gains are limited to this multiple of the slider range.
const MAX_GAIN_FACTOR: f64 = 2.0;

/// Precomputed solver for one sample rate.
#[derive(Debug, Clone)]
pub struct GraphicDesigner {
    sample_rate: f64,
    bandwidth: f64,
    /// Row weights of the fit (centres, then midpoints).
    weights: Vec<f64>,
    /// Bands whose centre lies below the design limit for this sample rate.
    active_bands: usize,
    /// Fit frequencies: centres, then the geometric midpoints between them.
    fit_points: Vec<ResponsePoint>,
    pseudo_inverse: Matrix,
}

impl GraphicDesigner {
    pub fn new(sample_rate: f64) -> Self {
        Self::with_params(sample_rate, BANDWIDTH_OCTAVES, MIDPOINT_WEIGHT)
    }

    fn with_params(sample_rate: f64, bandwidth: f64, midpoint_weight: f64) -> Self {
        let active_bands = (0..BAND_COUNT)
            .take_while(|&i| exact_centre(i) < MAX_FREQ_RATIO * sample_rate * 0.95)
            .count();
        let centres: Vec<f64> = (0..active_bands).map(exact_centre).collect();
        let midpoints = centres.windows(2).map(|w| (w[0] * w[1]).sqrt());
        let fit_freqs: Vec<f64> = centres.iter().copied().chain(midpoints).collect();

        let fit_points: Vec<ResponsePoint> = fit_freqs
            .iter()
            .map(|&f| ResponsePoint::new(f, sample_rate))
            .collect();
        let weights: Vec<f64> = (0..fit_points.len())
            .map(|row| {
                if row < active_bands {
                    1.0
                } else {
                    midpoint_weight
                }
            })
            .collect();

        let mut interaction = Matrix::zeros(fit_freqs.len(), active_bands);
        for band in 0..active_bands {
            let c = band_coefficients(band, PROTOTYPE_GAIN_DB, bandwidth, sample_rate);
            for (row, &p) in fit_points.iter().enumerate() {
                let db = c.magnitude_db_at(p);
                interaction.set(row, band, weights[row] * db / PROTOTYPE_GAIN_DB);
            }
        }
        GraphicDesigner {
            sample_rate,
            bandwidth,
            weights,
            active_bands,
            fit_points,
            pseudo_inverse: interaction.ridge_pseudo_inverse(RIDGE),
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Number of bands that can be realised at this sample rate; sliders of
    /// higher bands have no effect.
    pub fn active_bands(&self) -> usize {
        self.active_bands
    }

    /// Corrected filter gains for the given slider targets.
    pub fn solve(&self, settings: &GraphicSettings) -> [f64; BAND_COUNT] {
        let n = self.active_bands;
        let targets = settings.clamped_targets();
        let limit = settings.range_db.abs() * MAX_GAIN_FACTOR;
        let mut gains = [0.0; BAND_COUNT];
        if targets[..n].iter().all(|&t| t == 0.0) {
            return gains;
        }

        // Targets at the midpoints are the mean of the neighbouring sliders.
        let fit_targets: Vec<f64> = targets[..n]
            .iter()
            .copied()
            .chain(targets[..n].windows(2).map(|w| 0.5 * (w[0] + w[1])))
            .collect();

        let mut residual: Vec<f64> = fit_targets
            .iter()
            .zip(&self.weights)
            .map(|(t, w)| t * w)
            .collect();
        let mut step = vec![0.0; n];
        let mut response = vec![0.0; self.fit_points.len()];
        for _ in 0..=REFINEMENT_STEPS {
            self.pseudo_inverse.mul_vec(&residual, &mut step);
            for (g, s) in gains.iter_mut().zip(&step) {
                *g = (*g + s).clamp(-limit, limit);
            }
            self.response_at_fit(&gains[..n], &mut response);
            let mut worst = 0.0f64;
            for (((r, t), h), w) in residual
                .iter_mut()
                .zip(&fit_targets)
                .zip(&response)
                .zip(&self.weights)
            {
                *r = w * (t - h);
                worst = worst.max(r.abs());
            }
            if worst < CONVERGED_DB {
                break;
            }
        }
        gains
    }

    fn response_at_fit(&self, gains: &[f64], out: &mut [f64]) {
        // Multiply squared magnitudes and take one logarithm per point; the
        // product of 32 bands of at most ±24 dB stays far inside f64 range.
        out.fill(1.0);
        for (band, &g) in gains.iter().enumerate() {
            if g != 0.0 {
                let c = band_coefficients(band, g, self.bandwidth, self.sample_rate);
                for (o, &p) in out.iter_mut().zip(&self.fit_points) {
                    *o *= c.magnitude_squared_at(p);
                }
            }
        }
        out.iter_mut()
            .for_each(|o| *o = 10.0 * o.max(1e-30).log10());
    }

    /// Active stages for the audio thread, with the preamp folded into the
    /// first stage so it costs nothing extra.
    pub fn coefficients(&self, settings: &GraphicSettings) -> Vec<Coefficients> {
        let gains = self.solve(settings);
        let stages = gains
            .iter()
            .enumerate()
            .filter(|(_, g)| g.abs() > 1e-6)
            .map(|(band, &g)| band_coefficients(band, g, self.bandwidth, self.sample_rate))
            .collect();
        crate::fold_gain(stages, db_to_linear(settings.preamp_db))
    }
}

fn band_coefficients(band: usize, gain_db: f64, bandwidth: f64, sample_rate: f64) -> Coefficients {
    let freq = exact_centre(band);
    Coefficients::design(
        &BiquadSpec {
            kind: FilterKind::Bell,
            freq,
            gain_db,
            q: q_for_octave_bandwidth(bandwidth, freq, sample_rate),
        },
        sample_rate,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::cascade_db;

    fn settings(gains: [f64; BAND_COUNT]) -> GraphicSettings {
        GraphicSettings {
            gains_db: gains,
            ..Default::default()
        }
    }

    /// Deterministic pseudo-random slider settings in ±range.
    fn random_settings(seed: u64, range: f64) -> GraphicSettings {
        let mut x = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut gains = [0.0; BAND_COUNT];
        for g in &mut gains {
            x ^= x >> 33;
            x = x.wrapping_mul(0xff51afd7ed558ccd);
            x ^= x >> 33;
            *g = ((x % 2001) as f64 / 1000.0 - 1.0) * range;
        }
        settings(gains)
    }

    /// Random walk with steps of at most 3 dB per band, like a typical
    /// hand-drawn or AutoEQ-style curve.
    fn smooth_settings(seed: u64) -> GraphicSettings {
        let steps = random_settings(seed, 3.0);
        let mut gains = [0.0; BAND_COUNT];
        let mut acc = 0.0f64;
        for (g, s) in gains.iter_mut().zip(steps.gains_db) {
            acc = (acc + s).clamp(-12.0, 12.0);
            *g = acc;
        }
        settings(gains)
    }

    fn max_centre_error(designer: &GraphicDesigner, s: &GraphicSettings) -> f64 {
        let stages = designer.coefficients(s);
        let fs = designer.sample_rate();
        (0..designer.active_bands())
            .map(|b| (cascade_db(&stages, exact_centre(b), fs) - s.gains_db[b]).abs())
            .fold(0.0, f64::max)
    }

    #[test]
    #[ignore = "parameter sweep, run manually"]
    fn sweep_parameters() {
        for bw in [1.0 / 3.0, 0.4, 0.44, 0.5] {
            for w in [0.0, 0.1, 0.25] {
                let d = GraphicDesigner::with_params(48_000.0, bw, w);
                let (mut centre, mut mid) = (0.0f64, 0.0f64);
                for seed in 0..100 {
                    let s = random_settings(seed, 12.0);
                    centre = centre.max(max_centre_error(&d, &s));
                    let stages = d.coefficients(&s);
                    for b in 0..d.active_bands() - 1 {
                        let f = (exact_centre(b) * exact_centre(b + 1)).sqrt();
                        let t = 0.5 * (s.gains_db[b] + s.gains_db[b + 1]);
                        mid = mid.max((cascade_db(&stages, f, 48_000.0) - t).abs());
                    }
                }
                let ramp = settings([12.0; BAND_COUNT]);
                let flat_err = max_centre_error(&d, &ramp);
                let mut smooth_mid = 0.0f64;
                for seed in 0..100 {
                    let s = smooth_settings(seed);
                    let stages = d.coefficients(&s);
                    for b in 0..d.active_bands() - 1 {
                        let f = (exact_centre(b) * exact_centre(b + 1)).sqrt();
                        let t = 0.5 * (s.gains_db[b] + s.gains_db[b + 1]);
                        smooth_mid = smooth_mid.max((cascade_db(&stages, f, 48_000.0) - t).abs());
                    }
                }
                println!(
                    "bw {bw:5.3} w {w:4}: centre {centre:6.3} mid {mid:6.3} all+12 {flat_err:6.3} smooth-mid {smooth_mid:6.3}"
                );
            }
        }
    }

    #[test]
    fn exact_centres_round_to_nominal() {
        for (i, nominal) in NOMINAL_CENTRES.iter().enumerate() {
            assert!((exact_centre(i) / nominal - 1.0).abs() < 0.03, "{i}");
        }
    }

    #[test]
    fn flat_settings_produce_no_stages() {
        let d = GraphicDesigner::new(48_000.0);
        assert!(d.coefficients(&GraphicSettings::default()).is_empty());
    }

    #[test]
    fn single_band_hits_its_target() {
        let d = GraphicDesigner::new(48_000.0);
        let mut gains = [0.0; BAND_COUNT];
        gains[18] = 9.0;
        assert!(max_centre_error(&d, &settings(gains)) < 0.1);
    }

    #[test]
    fn random_settings_match_sliders_within_half_a_db() {
        for fs in [44_100.0, 48_000.0, 96_000.0] {
            let d = GraphicDesigner::new(fs);
            for seed in 0..200 {
                let s = random_settings(seed, 12.0);
                let err = max_centre_error(&d, &s);
                assert!(err < 0.5, "fs {fs} seed {seed}: {err} dB");
            }
        }
    }

    #[test]
    fn smooth_curves_have_little_ripple_between_centres() {
        let d = GraphicDesigner::new(48_000.0);
        for seed in 0..100 {
            let s = smooth_settings(seed);
            let stages = d.coefficients(&s);
            for b in 0..d.active_bands() - 1 {
                let f = (exact_centre(b) * exact_centre(b + 1)).sqrt();
                let t = 0.5 * (s.gains_db[b] + s.gains_db[b + 1]);
                let err = (cascade_db(&stages, f, 48_000.0) - t).abs();
                assert!(err < 1.0, "seed {seed} band {b}: {err}");
            }
        }
    }

    #[test]
    fn neighbouring_bands_do_not_stack() {
        // All sliders at +12: uncompensated peaking filters would sum to far
        // more than +12 dB.
        let d = GraphicDesigner::new(48_000.0);
        let err = max_centre_error(&d, &settings([12.0; BAND_COUNT]));
        assert!(err < 0.5, "{err}");
    }

    #[test]
    fn alternating_extremes_stay_bounded() {
        let d = GraphicDesigner::new(48_000.0);
        let mut gains = [0.0; BAND_COUNT];
        for (i, g) in gains.iter_mut().enumerate() {
            *g = if i % 2 == 0 { 12.0 } else { -12.0 };
        }
        let solved = d.solve(&settings(gains));
        assert!(solved.iter().all(|g| g.abs() <= 24.0));
    }

    #[test]
    fn high_bands_are_dropped_at_low_sample_rates() {
        let d = GraphicDesigner::new(32_000.0);
        assert!(d.active_bands() < BAND_COUNT);
        assert!(exact_centre(d.active_bands() - 1) < 16_000.0);
    }

    #[test]
    fn preamp_is_folded_in() {
        let d = GraphicDesigner::new(48_000.0);
        let s = GraphicSettings {
            preamp_db: -6.0,
            ..Default::default()
        };
        let stages = d.coefficients(&s);
        assert_eq!(stages.len(), 1);
        assert!((cascade_db(&stages, 1000.0, 48_000.0) + 6.0).abs() < 1e-9);
    }
}
