//! Analytic frequency-response evaluation for drawing curves.

use crate::biquad::{Coefficients, ResponsePoint};

/// Magnitude of a cascade in dB at `freq`.
pub fn cascade_db(stages: &[Coefficients], freq: f64, sample_rate: f64) -> f64 {
    stages
        .iter()
        .map(|c| c.magnitude_db(freq, sample_rate))
        .sum()
}

/// Fills `out` with `out.len()` log-spaced frequencies from `low` to `high`.
pub fn log_frequencies(low: f64, high: f64, out: &mut [f64]) {
    let n = out.len();
    let ratio = (high / low).ln();
    for (i, f) in out.iter_mut().enumerate() {
        let t = if n > 1 {
            i as f64 / (n - 1) as f64
        } else {
            0.0
        };
        *f = low * (ratio * t).exp();
    }
}

/// Prepares a frequency grid for repeated evaluation.
pub fn response_points(freqs: &[f64], sample_rate: f64) -> Vec<ResponsePoint> {
    freqs
        .iter()
        .map(|&f| ResponsePoint::new(f, sample_rate))
        .collect()
}

/// Writes the cascade's dB response at `points` into `out`.
///
/// Multiplies the squared magnitudes stage by stage and takes one logarithm
/// per point at the end: for a 32-band curve that is 32× fewer `log10`
/// calls than summing per-stage dB values, which dominated the cost.
pub fn cascade_db_into(stages: &[Coefficients], points: &[ResponsePoint], out: &mut [f64]) {
    let out = &mut out[..points.len()];
    out.fill(1.0);
    for c in stages {
        for (o, &p) in out.iter_mut().zip(points) {
            *o *= c.magnitude_squared_at(p);
        }
    }
    for o in out.iter_mut() {
        *o = 10.0 * o.max(1e-30).log10();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_grid_endpoints() {
        let mut f = [0.0; 5];
        log_frequencies(20.0, 20_000.0, &mut f);
        assert!((f[0] - 20.0).abs() < 1e-9);
        assert!((f[2] - 632.455_532).abs() < 1e-5);
        assert!((f[4] - 20_000.0).abs() < 1e-6);
    }

    #[test]
    fn cascade_into_matches_per_stage_sum() {
        use crate::biquad::{BiquadSpec, FilterKind};
        let fs = 48_000.0;
        let stages: Vec<_> = (0..32)
            .map(|i| {
                let spec = BiquadSpec {
                    kind: FilterKind::Bell,
                    freq: 20.0 * 1.24f64.powi(i),
                    gain_db: if i % 2 == 0 { 9.0 } else { -11.0 },
                    q: 4.0,
                };
                Coefficients::design(&spec, fs)
            })
            .collect();
        let mut freqs = [0.0; 64];
        log_frequencies(10.0, 22_000.0, &mut freqs);
        let points = response_points(&freqs, fs);
        let mut out = [0.0; 64];
        cascade_db_into(&stages, &points, &mut out);
        for (&f, &db) in freqs.iter().zip(&out) {
            assert!((db - cascade_db(&stages, f, fs)).abs() < 1e-9);
        }
    }

    #[test]
    fn empty_cascade_is_flat() {
        let points = response_points(&[100.0, 1000.0], 48_000.0);
        let mut out = [5.0; 2];
        cascade_db_into(&[], &points, &mut out);
        assert_eq!(out, [0.0; 2]);
    }
}
