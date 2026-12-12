//! Biquad design (RBJ Audio EQ Cookbook) and analytic response evaluation.

use std::f64::consts::PI;

/// Filter shapes from the RBJ Audio EQ Cookbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FilterKind {
    Bell,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    Notch,
    BandPass,
    AllPass,
}

impl FilterKind {
    pub const ALL: [FilterKind; 8] = [
        FilterKind::Bell,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::Notch,
        FilterKind::BandPass,
        FilterKind::AllPass,
    ];

    /// Whether the gain parameter affects this shape.
    pub fn uses_gain(self) -> bool {
        matches!(
            self,
            FilterKind::Bell | FilterKind::LowShelf | FilterKind::HighShelf
        )
    }
}

/// Parameters of one biquad section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadSpec {
    pub kind: FilterKind,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
}

/// Normalised biquad coefficients (`a0 == 1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// Lowest design frequency in Hz.
pub const MIN_FREQ: f64 = 1.0;
/// Highest design frequency as a fraction of the sample rate; the bilinear
/// transform degenerates at Nyquist.
pub const MAX_FREQ_RATIO: f64 = 0.49;
/// Smallest accepted Q; lower values make shelves overshoot without bound.
pub const MIN_Q: f64 = 0.025;

impl Coefficients {
    pub const IDENTITY: Coefficients = Coefficients::gain(1.0);

    /// A pure gain stage.
    pub const fn gain(linear: f64) -> Self {
        Coefficients {
            b0: linear,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Designs a section for `sample_rate`. Frequency and Q are clamped to the
    /// range where the bilinear-transform design stays well-defined.
    pub fn design(spec: &BiquadSpec, sample_rate: f64) -> Self {
        let freq = spec.freq.clamp(MIN_FREQ, MAX_FREQ_RATIO * sample_rate);
        let q = spec.q.max(MIN_Q);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a = 10f64.powf(spec.gain_db / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match spec.kind {
            FilterKind::Bell => {
                if spec.gain_db == 0.0 {
                    return Self::IDENTITY;
                }
                (
                    1.0 + alpha * a,
                    -2.0 * cos,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos,
                    1.0 - alpha / a,
                )
            }
            FilterKind::LowShelf => {
                if spec.gain_db == 0.0 {
                    return Self::IDENTITY;
                }
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - k),
                    (a + 1.0) + (a - 1.0) * cos + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - k,
                )
            }
            FilterKind::HighShelf => {
                if spec.gain_db == 0.0 {
                    return Self::IDENTITY;
                }
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - k),
                    (a + 1.0) - (a - 1.0) * cos + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - k,
                )
            }
            FilterKind::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::AllPass => (
                1.0 - alpha,
                -2.0 * cos,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
        };
        Coefficients {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Multiplies the section's output by `linear`.
    pub fn scaled(self, linear: f64) -> Self {
        Coefficients {
            b0: self.b0 * linear,
            b1: self.b1 * linear,
            b2: self.b2 * linear,
            ..self
        }
    }

    /// Squared magnitude at `freq`.
    ///
    /// Uses the cookbook's `sin²(w/2)` form instead of evaluating `e^{jw}`
    /// directly: it keeps full precision for low frequencies, where
    /// `1 - cos(w)` would cancel catastrophically.
    pub fn magnitude_squared(&self, freq: f64, sample_rate: f64) -> f64 {
        self.magnitude_squared_at(ResponsePoint::new(freq, sample_rate))
    }

    /// Squared magnitude at a precomputed evaluation point.
    pub fn magnitude_squared_at(&self, point: ResponsePoint) -> f64 {
        let phi = point.0;
        let poly = |c0: f64, c1: f64, c2: f64| {
            (c0 + c1 + c2).powi(2) - 4.0 * (c0 * c1 + 4.0 * c0 * c2 + c1 * c2) * phi
                + 16.0 * c0 * c2 * phi * phi
        };
        let num = poly(self.b0, self.b1, self.b2).max(0.0);
        let den = poly(1.0, self.a1, self.a2).max(f64::MIN_POSITIVE);
        num / den
    }

    /// Magnitude in dB at a precomputed evaluation point.
    pub fn magnitude_db_at(&self, point: ResponsePoint) -> f64 {
        10.0 * self.magnitude_squared_at(point).max(1e-30).log10()
    }

    /// Magnitude in dB at `freq`, floored at -300 dB for exact zeros.
    pub fn magnitude_db(&self, freq: f64, sample_rate: f64) -> f64 {
        self.magnitude_db_at(ResponsePoint::new(freq, sample_rate))
    }
}

/// A frequency prepared for repeated response evaluation (`sin²(πf/fs)`),
/// so curves and solvers evaluating many filters at the same frequencies pay
/// for the trigonometry once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResponsePoint(f64);

impl ResponsePoint {
    pub fn new(freq: f64, sample_rate: f64) -> Self {
        ResponsePoint((PI * freq / sample_rate).sin().powi(2))
    }
}

/// Q that gives a bell or band filter at `freq` a digital bandwidth of
/// `octaves`, using the cookbook's bandwidth form. Unlike a fixed Q, this
/// compensates the bilinear transform's bandwidth cramping towards Nyquist,
/// which otherwise makes high graphic-EQ bands too narrow.
pub fn q_for_octave_bandwidth(octaves: f64, freq: f64, sample_rate: f64) -> f64 {
    let w0 = 2.0 * PI * freq.clamp(MIN_FREQ, MAX_FREQ_RATIO * sample_rate) / sample_rate;
    1.0 / (2.0 * (std::f64::consts::LN_2 / 2.0 * octaves * w0 / w0.sin()).sinh())
}

/// Converts decibels to a linear amplitude factor.
pub fn db_to_linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    fn spec(kind: FilterKind, freq: f64, gain_db: f64, q: f64) -> BiquadSpec {
        BiquadSpec {
            kind,
            freq,
            gain_db,
            q,
        }
    }

    /// Reference magnitude via direct complex evaluation of H(e^{jw}).
    fn complex_db(c: &Coefficients, freq: f64) -> f64 {
        let w = 2.0 * PI * freq / FS;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = c.b0 + c.b1 * c1 + c.b2 * c2;
        let ni = -(c.b1 * s1 + c.b2 * s2);
        let dr = 1.0 + c.a1 * c1 + c.a2 * c2;
        let di = -(c.a1 * s1 + c.a2 * s2);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }

    #[test]
    fn analytic_matches_complex_evaluation() {
        for kind in FilterKind::ALL {
            let c = Coefficients::design(&spec(kind, 1234.0, 6.0, 1.3), FS);
            for f in [20.0, 200.0, 1000.0, 1234.0, 5000.0, 18_000.0] {
                let (a, b) = (c.magnitude_db(f, FS), complex_db(&c, f));
                if b > -120.0 {
                    assert!((a - b).abs() < 1e-9, "{kind:?} at {f}: {a} vs {b}");
                }
            }
        }
    }

    #[test]
    fn defining_points() {
        let bell = Coefficients::design(&spec(FilterKind::Bell, 1000.0, 9.0, 2.0), FS);
        assert!((bell.magnitude_db(1000.0, FS) - 9.0).abs() < 1e-9);
        assert!(bell.magnitude_db(1.0, FS).abs() < 1e-3);

        let ls = Coefficients::design(&spec(FilterKind::LowShelf, 300.0, -8.0, 0.707), FS);
        assert!((ls.magnitude_db(300.0, FS) + 4.0).abs() < 1e-9);
        assert!((ls.magnitude_db(2.0, FS) + 8.0).abs() < 1e-3);

        let hs = Coefficients::design(&spec(FilterKind::HighShelf, 4000.0, 6.0, 0.707), FS);
        assert!((hs.magnitude_db(4000.0, FS) - 3.0).abs() < 1e-9);
        assert!((hs.magnitude_db(FS / 2.0, FS) - 6.0).abs() < 1e-9);

        let corner = 10.0 * 0.5f64.log10();
        let lp = Coefficients::design(&spec(FilterKind::LowPass, 2000.0, 0.0, 0.5f64.sqrt()), FS);
        assert!((lp.magnitude_db(2000.0, FS) - corner).abs() < 1e-9);
        let hp = Coefficients::design(&spec(FilterKind::HighPass, 80.0, 0.0, 0.5f64.sqrt()), FS);
        assert!((hp.magnitude_db(80.0, FS) - corner).abs() < 1e-9);

        let bp = Coefficients::design(&spec(FilterKind::BandPass, 700.0, 0.0, 3.0), FS);
        assert!(bp.magnitude_db(700.0, FS).abs() < 1e-9);
        let notch = Coefficients::design(&spec(FilterKind::Notch, 50.0, 0.0, 10.0), FS);
        assert!(notch.magnitude_db(50.0, FS) < -200.0);
        let ap = Coefficients::design(&spec(FilterKind::AllPass, 900.0, 0.0, 0.8), FS);
        for f in [10.0, 900.0, 15_000.0] {
            assert!(ap.magnitude_db(f, FS).abs() < 1e-9);
        }
    }

    #[test]
    fn zero_gain_shapes_are_identity() {
        for kind in [
            FilterKind::Bell,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
        ] {
            assert!(Coefficients::design(&spec(kind, 500.0, 0.0, 1.0), FS).is_identity());
        }
    }

    #[test]
    fn out_of_range_parameters_stay_stable() {
        for kind in FilterKind::ALL {
            for (f, q) in [(0.0, 0.0), (30_000.0, 100.0), (FS / 2.0, 1e-9)] {
                let c = Coefficients::design(&spec(kind, f, 12.0, q), FS);
                // Stability triangle for a2 / a1.
                assert!(
                    c.a2.abs() < 1.0 && c.a1.abs() < 1.0 + c.a2,
                    "{kind:?} {f} {q}"
                );
            }
        }
    }
}
