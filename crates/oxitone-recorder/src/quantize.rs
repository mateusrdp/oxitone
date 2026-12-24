//! Floating point samples to integers.

use crate::Depth;

/// Rounds to 24 bits, or dithers to 16. Samples beyond full scale are clipped.
pub(crate) struct Quantizer {
    full_scale: f32,
    is_dithered: bool,
    random: u32,
}

impl Quantizer {
    pub fn new(depth: Depth) -> Self {
        Self {
            full_scale: (1u32 << (depth.bits() - 1)) as f32,
            is_dithered: depth == Depth::Int16,
            random: 0x9e37_79b9,
        }
    }

    pub fn quantize(&mut self, sample: f32) -> i32 {
        let mut scaled = sample * self.full_scale;
        // Digital silence stays silent.
        if self.is_dithered && sample != 0.0 {
            scaled += self.uniform() - self.uniform();
        }
        scaled
            .round()
            .clamp(-self.full_scale, self.full_scale - 1.0) as i32
    }

    /// From 0 to 1, by xorshift.
    fn uniform(&mut self) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random as f32 / u32::MAX as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_exact_at_24_bits_and_clipped() {
        let mut quantizer = Quantizer::new(Depth::Int24);
        let of = [0.0, 0.5, -1.0, 1.0, 7.0, 3.0 / 8_388_608.0].map(|s| quantizer.quantize(s));
        assert_eq!(of, [0, 4_194_304, -8_388_608, 8_388_607, 8_388_607, 3]);
    }

    #[test]
    fn dither_keeps_what_is_below_the_last_bit() {
        let mut quantizer = Quantizer::new(Depth::Int16);
        let quiet = 0.25 / 32_768.0;
        let sum: i32 = (0..100_000).map(|_| quantizer.quantize(quiet)).sum();
        assert!((f64::from(sum) / 100_000.0 - 0.25).abs() < 0.02);
        assert_eq!(quantizer.quantize(0.0), 0);
    }
}
