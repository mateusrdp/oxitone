//! Fast base-2 logarithm and exponential on `f32`, for converting between
//! linear levels and decibels once per sample and group.
//!
//! Both are branch-free bit manipulation plus a short polynomial, so loops
//! over them vectorize. The polynomials are minimax fits (error in the
//! comments, from the fitting run); the tests check the decibel error
//! against `std` over the whole useful range, with the target of the
//! dynamics core: within 0.01 dB.

/// 20·log10(2): decibels per doubling of an amplitude.
pub const DB_PER_OCTAVE_AMPLITUDE: f32 = 6.020_6;
/// 10·log10(2): decibels per doubling of a power.
pub const DB_PER_OCTAVE_POWER: f32 = 3.010_3;

/// Smallest power the dynamics code takes the logarithm of (−180 dB), which
/// keeps silence a normal number.
pub const POWER_FLOOR: f32 = 1e-18;

/// `log2(x)` for a normal, positive `x`. Maximum error 1.3e-5 (0.00008 dB
/// as an amplitude ratio). Zero, negative, denormal, infinite and NaN
/// inputs give meaningless results; floor the argument with
/// [`POWER_FLOOR`].
#[inline(always)]
pub fn log2(x: f32) -> f32 {
    let bits = x.to_bits();
    // Split at √2, not at 1.0, so the mantissa lies in [0.71, 1.41) and a
    // lower-degree polynomial is accurate on both sides of 1.
    let exponent = (bits.wrapping_sub(0x3f35_04f3) as i32) >> 23;
    let mantissa = f32::from_bits(bits.wrapping_sub((exponent << 23) as u32));
    let t = mantissa - 1.0;
    let poly = t
        * (1.442_549_5
            + t * (-0.719_925_05 + t * (0.486_999_0 + t * (-0.397_016_54 + t * 0.253_829_78))));
    exponent as f32 + poly
}

/// `2^x`, with `x` limited to [−126, 126]. Maximum relative error 2.7e-6
/// (0.00002 dB).
#[inline(always)]
pub fn exp2(x: f32) -> f32 {
    const MAGIC: f32 = 12_582_912.0; // 1.5 · 2^23: adding it rounds to an integer
    let x = x.clamp(-126.0, 126.0);
    let shifted = x + MAGIC;
    let integer = shifted.to_bits().wrapping_sub(MAGIC.to_bits()) as i32;
    let t = x - (shifted - MAGIC); // in [−0.5, 0.5]
    let poly = 1.000_000_15
        + t * (0.693_121_07 + t * (0.240_218_66 + t * (0.055_921_75 + t * 0.009_685_68)));
    f32::from_bits(((integer + 127) << 23) as u32) * poly
}

/// Power (amplitude squared) in decibels.
#[inline(always)]
pub fn power_to_db(power: f32) -> f32 {
    log2(power.max(POWER_FLOOR)) * DB_PER_OCTAVE_POWER
}

/// Linear amplitude factor for a gain in decibels.
#[inline(always)]
pub fn db_to_gain(db: f32) -> f32 {
    exp2(db * (1.0 / DB_PER_OCTAVE_AMPLITUDE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log2_stays_within_a_hundredth_of_a_decibel_over_the_audio_range() {
        let mut worst = 0.0f64;
        // −180 dB to +60 dB in power, in small steps and on both sides of
        // every power of two.
        let mut db = -180.0f64;
        while db <= 60.0 {
            let power = 10f64.powf(db / 10.0) as f32;
            let fast = f64::from(power_to_db(power));
            let exact = 10.0 * f64::from(power).log10();
            worst = worst.max((fast - exact).abs());
            db += 0.0137;
        }
        assert!(worst < 0.001, "worst error {worst} dB");
    }

    #[test]
    fn exp2_stays_within_a_hundredth_of_a_decibel() {
        let mut worst = 0.0f64;
        let mut db = -160.0f64;
        while db <= 60.0 {
            let fast = f64::from(db_to_gain(db as f32));
            let exact = 10f64.powf(db / 20.0);
            worst = worst.max((20.0 * (fast / exact).log10()).abs());
            db += 0.0123;
        }
        assert!(worst < 0.001, "worst error {worst} dB");
    }

    #[test]
    fn exact_at_unity_and_at_powers_of_two() {
        assert!((log2(1.0)).abs() < 1e-5);
        assert!((log2(8.0) - 3.0).abs() < 2e-5);
        assert!((exp2(0.0) - 1.0).abs() < 1e-6);
        assert!((exp2(-10.0) - 1.0 / 1024.0).abs() < 1e-8);
    }

    #[test]
    fn exp2_limits_its_argument() {
        assert!(exp2(1e9).is_finite());
        assert!(exp2(-1e9) > 0.0);
    }
}
