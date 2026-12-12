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

/// Adds the cascade's dB response at `points` to `out`, so the responses of
/// several plugins can be accumulated into one combined curve.
pub fn accumulate_db(stages: &[Coefficients], points: &[ResponsePoint], out: &mut [f64]) {
    for c in stages {
        for (o, &p) in out.iter_mut().zip(points) {
            *o += c.magnitude_db_at(p);
        }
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
    fn accumulation_adds_curves() {
        let g = Coefficients::gain(2.0);
        let points = response_points(&[100.0, 1000.0], 48_000.0);
        let mut out = [1.0; 2];
        accumulate_db(&[g, g], &points, &mut out);
        let expected = 1.0 + 2.0 * 20.0 * 2f64.log10();
        assert!(out.iter().all(|v| (v - expected).abs() < 1e-9));
    }
}
