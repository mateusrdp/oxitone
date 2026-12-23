//! Keeps broken samples out of the recursive filters. One NaN would stay in
//! their state for good, and a finite but absurd sample would ring for
//! seconds. Runs on the audio thread.

use multiversion::multiversion;

/// Largest magnitude let through: 60 dB above full scale, far beyond any
/// real signal.
pub const MAX_SAMPLE: f32 = 1000.0;

/// Replaces samples that are not finite or beyond [`MAX_SAMPLE`] by silence
/// and leaves all others as they are, bit for bit.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
pub fn silence_invalid(samples: &mut [f32]) {
    for s in samples {
        // False for NaN.
        *s = if s.abs() <= MAX_SAMPLE { *s } else { 0.0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_invalid_samples_change() {
        let valid = [0.0, -0.0, 1.0, -1.5, f32::MIN_POSITIVE / 2.0, MAX_SAMPLE];
        let mut data = valid.to_vec();
        data.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e38, -1000.1]);
        silence_invalid(&mut data);
        for (a, b) in data.iter().zip(valid) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        assert_eq!(data[valid.len()..], [0.0; 5]);
    }
}
