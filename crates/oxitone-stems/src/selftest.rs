//! One pass over a made-up signal, compared with what the official code returned.
//!
//! Burn picks its kernels by speed and never checks what they return, and on
//! some cards the fastest one is wrong (D127).

use crate::{Engine, Error, Result, STEMS, Separator, StemAudio, TRAINED_WINDOW};

/// Largest accepted error of a stem. CUDA stays below 1.5e-4 and Vulkan below
/// 1e-7; the faulty kernel gives 1.8e-3 at 7.8 s and 3e-3 at 2 s.
const LIMIT: f32 = 5e-4;
const BLOCK: usize = 1024;

/// Chords, a bass line, noise bursts and a gliding voice, so that every stem
/// has something to find. The same on every machine.
pub fn signal(window: usize) -> [Vec<f32>; 2] {
    let mut noise = Noise(0x6f78_6974);
    let mut left = Vec::with_capacity(window);
    let mut right = Vec::with_capacity(window);
    let tone = |t: f64, hz: f64, partials: u32| -> f64 {
        let partial = |n: u32| (std::f64::consts::TAU * hz * f64::from(n) * t).sin() / f64::from(n);
        (1..=partials).map(partial).sum()
    };
    for i in 0..window {
        let t = i as f64 / f64::from(crate::SAMPLE_RATE);
        let beat = t % 0.5;
        let chord = [220.0, 277.18, 329.63].map(|hz| tone(t, hz, 5));
        let chord = chord.iter().sum::<f64>() * (-3.0 * beat).exp();
        let bass = tone(t, if t % 2.0 < 1.0 { 55.0 } else { 82.41 }, 3);
        let burst = f64::from(noise.next()) * (-30.0 * beat).exp();
        let voice = tone(t + 0.004 * (5.0 * t).sin(), 392.0, 8) * (0.5 + 0.5 * (1.3 * t).sin());
        let both = 0.12 * bass + 0.2 * burst + 0.08 * voice;
        left.push((both + 0.09 * chord) as f32);
        right.push((both + 0.05 * chord) as f32);
    }
    [left, right]
}

/// A short stand-in for the stems that still notices an error in any sample:
/// each block of a channel is added up with random signs. The error of a sum is
/// about the error of a sample, once divided by the square root of their number.
pub fn signature(stems: &[StemAudio]) -> Vec<f32> {
    let mut signs = Noise(0x7369_676e);
    let channels = stems.iter().flat_map(|stem| [&stem.left, &stem.right]);
    let blocks = channels.flat_map(|channel| channel.chunks(BLOCK));
    blocks
        .map(|block| {
            let signed = block.iter().map(|sample| match signs.next() < 0.0 {
                true => -f64::from(*sample),
                false => f64::from(*sample),
            });
            (signed.sum::<f64>() / (block.len() as f64).sqrt()) as f32
        })
        .collect()
}

/// The largest error of a stem's channel, as a root mean square.
pub fn error(found: &[f32], expected: &[f32]) -> f32 {
    if found.len() != expected.len() || found.is_empty() {
        return f32::INFINITY;
    }
    let channel = found.len() / (2 * STEMS.len());
    let errors = found.chunks(channel).zip(expected.chunks(channel));
    let errors = errors.map(|(found, expected)| {
        let squares = found.iter().zip(expected).map(|(a, b)| (a - b).powi(2));
        (squares.sum::<f32>() / channel as f32).sqrt()
    });
    errors.fold(0.0, |worst, e| {
        if e.is_nan() {
            f32::INFINITY
        } else {
            worst.max(e)
        }
    })
}

/// Fails if the engine is wrong. Its first pass also tunes it for the window.
pub fn check<E: Engine>(separator: &mut Separator<E>, window: usize) -> Result<f32> {
    let expected = stored(window)
        .ok_or_else(|| Error::Engine(format!("no stored result for {window} frames")))?;
    let [left, right] = signal(window);
    let error = error(&signature(&separator.separate(&left, &right)?), &expected);
    match error <= LIMIT {
        true => Ok(error),
        false => Err(Error::SelfTest(error)),
    }
}

fn stored(window: usize) -> Option<Vec<f32>> {
    let bytes: &[u8] = match window {
        88_200 => include_bytes!("selftest/88200.f32"),
        132_300 => include_bytes!("selftest/132300.f32"),
        220_500 => include_bytes!("selftest/220500.f32"),
        TRAINED_WINDOW => include_bytes!("selftest/343980.f32"),
        _ => return None,
    };
    let values = bytes.as_chunks::<4>().0.iter();
    Some(values.map(|value| f32::from_le_bytes(*value)).collect())
}

struct Noise(u32);

impl Noise {
    /// From -1 to 1.
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (f64::from(self.0) / f64::from(u32::MAX) * 2.0 - 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WINDOWS;

    fn stems(error: f32) -> Vec<StemAudio> {
        let stem = |scale: f32| {
            let [left, right] = signal(WINDOWS[0]).map(|channel| {
                let samples = channel.iter().enumerate();
                samples
                    .map(|(i, s)| s * scale + if i % 3 == 0 { error } else { 0.0 })
                    .collect()
            });
            StemAudio { left, right }
        };
        (0..STEMS.len()).map(|i| stem(i as f32 / 5.0)).collect()
    }

    #[test]
    fn an_error_in_every_third_sample_is_found_at_its_size() {
        let good = signature(&stems(0.0));
        assert_eq!(error(&good, &good), 0.0);
        let found = error(&signature(&stems(0.01)), &good);
        let actual = 0.01 / 3f32.sqrt();
        assert!(
            (found / actual - 1.0).abs() < 0.4,
            "{found} instead of {actual}"
        );
        assert_eq!(error(&signature(&stems(f32::NAN)), &good), f32::INFINITY);
    }

    #[test]
    fn there_is_a_stored_result_for_every_window() {
        for window in WINDOWS {
            let stored = stored(window).unwrap();
            assert_eq!(stored.len(), window.div_ceil(BLOCK) * 2 * STEMS.len());
        }
    }
}
