//! The bass enhancer's design and its memoryless part.
//!
//! The signal path is: a 4th-order Linkwitz-Riley low-pass at *scope*
//! takes the band to enhance; the band is driven into a polynomial,
//! `even·u² + odd·u³` with `u = drive·band` held to ±1; a 4th-order
//! high-pass at *floor* removes what falls below what a speaker can play
//! (and the DC that the square makes); the result is scaled and added to the
//! dry signal. The filters are ordinary biquad cascades and run in
//! [`crate::Bank`]s; this module designs them and holds the part between.
//!
//! The band stops at about 250 Hz and the polynomial has degree 3, so the
//! harmonics stay below 750 Hz and nothing needs oversampling. The one
//! other source of high frequencies is the bound on `u`, which a polynomial
//! needs (its output grows with the cube of its input). Up to [`KNEE`] the
//! bound does nothing, and the design above holds exactly. Beyond it `u`
//! eases towards 1 along a curve with no corner in its slope, so that it
//! adds no aliasing. A driven band that reaches 1 and beyond is a flattened
//! wave all the same, with the steep edges that implies: that is high
//! frequency content the music itself asked for, and it grows with the
//! drive and with the band's frequency (D84).

use std::f64::consts::FRAC_1_SQRT_2;

use multiversion::multiversion;

use crate::biquad::{BiquadSpec, Coefficients, FilterKind, db_to_linear};

pub const MIN_SCOPE_HZ: f64 = 50.0;
pub const MAX_SCOPE_HZ: f64 = 250.0;
pub const MIN_FLOOR_HZ: f64 = 10.0;
pub const MAX_FLOOR_HZ: f64 = 100.0;
pub const MIN_DRIVE_DB: f64 = -12.0;
pub const MAX_DRIVE_DB: f64 = 12.0;

/// Level of the driven band up to which the polynomial is exact.
pub const KNEE: f32 = 0.5;
/// Width of the easing region above the knee, in input level, and its
/// curvature: `u = a − c·(a − KNEE)²` there, which reaches 1 with zero slope.
const EASING_WIDTH: f32 = 2.0 * (1.0 - KNEE);
const EASING_CURVATURE: f32 = 1.0 / (4.0 * (1.0 - KNEE));

/// What the user sets; one value per channel group.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct BassSettings {
    /// Gain of the added harmonics, 0 to 1. At 0 the plugin does nothing.
    pub amount: f64,
    /// Upper edge of the band the harmonics are made from.
    pub scope_hz: f64,
    /// Lower edge of what is added.
    pub floor_hz: f64,
    /// Balance of the harmonics: 0 is all 2nd, 1 all 3rd.
    pub harmonics: f64,
    /// Gain into the polynomial. More drive makes more harmonics from the
    /// same bass, and from quieter bass.
    pub drive_db: f64,
}

impl Default for BassSettings {
    fn default() -> Self {
        BassSettings {
            amount: 0.5,
            scope_hz: 120.0,
            floor_hz: 30.0,
            harmonics: 0.3,
            drive_db: 6.0,
        }
    }
}

impl BassSettings {
    /// The settings held to their ranges. The floor stays at least an
    /// octave under the scope, or the band between them would be empty.
    pub fn clamped(&self) -> Self {
        let scope_hz = self.scope_hz.clamp(MIN_SCOPE_HZ, MAX_SCOPE_HZ);
        BassSettings {
            amount: self.amount.clamp(0.0, 1.0),
            scope_hz,
            floor_hz: self
                .floor_hz
                .clamp(MIN_FLOOR_HZ, MAX_FLOOR_HZ.min(scope_hz / 2.0)),
            harmonics: self.harmonics.clamp(0.0, 1.0),
            drive_db: self.drive_db.clamp(MIN_DRIVE_DB, MAX_DRIVE_DB),
        }
    }

    /// The low-pass that takes the band: two Butterworth sections, which
    /// make a Linkwitz-Riley filter (−6 dB at the corner).
    pub fn low_pass(&self, sample_rate: f64) -> [Coefficients; 2] {
        butterworth_pair(FilterKind::LowPass, self.clamped().scope_hz, sample_rate)
    }

    /// The high-pass that removes the sub-bass the polynomial makes.
    pub fn high_pass(&self, sample_rate: f64) -> [Coefficients; 2] {
        butterworth_pair(FilterKind::HighPass, self.clamped().floor_hz, sample_rate)
    }
}

fn butterworth_pair(kind: FilterKind, freq: f64, sample_rate: f64) -> [Coefficients; 2] {
    let section = Coefficients::design(
        &BiquadSpec {
            kind,
            freq,
            gain_db: 0.0,
            q: FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    [section; 2]
}

/// The gains and the polynomial of one channel. Changes between two shapers
/// are ramped across a block, so moving a control never steps the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shaper {
    drive: f32,
    even: f32,
    odd: f32,
    dry: f32,
    wet: f32,
}

impl Shaper {
    /// The dry signal alone: the plugin does nothing.
    pub const OFF: Shaper = Shaper {
        drive: 1.0,
        even: 0.0,
        odd: 0.0,
        dry: 1.0,
        wet: 0.0,
    };

    /// The shaper for `settings`, with the whole output scaled by `level`
    /// (the loudness compensation).
    pub fn new(settings: &BassSettings, level: f64) -> Self {
        let s = settings.clamped();
        Shaper {
            drive: db_to_linear(s.drive_db) as f32,
            even: (1.0 - s.harmonics) as f32,
            odd: s.harmonics as f32,
            dry: level as f32,
            wet: (level * s.amount) as f32,
        }
    }

    /// Whether the output is the input, so that nothing needs processing.
    pub fn is_off(&self) -> bool {
        self.dry == 1.0 && self.wet == 0.0
    }

    /// Gain of the added harmonics.
    pub fn wet(&self) -> f32 {
        self.wet
    }

    fn same_curve(&self, other: &Shaper) -> bool {
        (self.drive, self.even, self.odd) == (other.drive, other.even, other.odd)
    }

    fn same_gains(&self, other: &Shaper) -> bool {
        (self.dry, self.wet) == (other.dry, other.wet)
    }
}

/// Replaces `band` with the polynomial of it, moving from `from`'s curve to
/// `to`'s across the slice (a slice with no change has the same shaper at
/// both ends and takes the fast path).
pub fn shape(band: &mut [f32], from: &Shaper, to: &Shaper) {
    if from.same_curve(to) {
        shape_steady(band, to.drive, to.even, to.odd);
    } else {
        shape_ramped(band, from, to);
    }
}

/// The driven band held to ±1: unchanged up to [`KNEE`], then bending to
/// level off at 1 with no step in its slope.
#[inline(always)]
fn limit(v: f32) -> f32 {
    let a = v.abs();
    let eased = (a - KNEE).clamp(0.0, EASING_WIDTH);
    (a - EASING_CURVATURE * eased * eased).min(1.0).copysign(v)
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn shape_steady(band: &mut [f32], drive: f32, even: f32, odd: f32) {
    for x in band.iter_mut() {
        let u = limit(*x * drive);
        *x = u * u * (even + odd * u);
    }
}

fn shape_ramped(band: &mut [f32], from: &Shaper, to: &Shaper) {
    let step = 1.0 / band.len().max(1) as f32;
    for (n, x) in band.iter_mut().enumerate() {
        let t = (n + 1) as f32 * step;
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let u = limit(*x * lerp(from.drive, to.drive));
        *x = u * u * (lerp(from.even, to.even) + lerp(from.odd, to.odd) * u);
    }
}

/// `out = dry·out + wet·harmonics`, with the gains moving from `from`'s to
/// `to`'s across the slice.
pub fn mix(out: &mut [f32], harmonics: &[f32], from: &Shaper, to: &Shaper) {
    debug_assert_eq!(out.len(), harmonics.len());
    if from.same_gains(to) {
        mix_steady(out, harmonics, to.dry, to.wet);
    } else {
        let step = 1.0 / out.len().max(1) as f32;
        for (n, (o, h)) in out.iter_mut().zip(harmonics).enumerate() {
            let t = (n + 1) as f32 * step;
            let dry = from.dry + (to.dry - from.dry) * t;
            let wet = from.wet + (to.wet - from.wet) * t;
            *o = dry * *o + wet * *h;
        }
    }
}

#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
fn mix_steady(out: &mut [f32], harmonics: &[f32], dry: f32, wet: f32) {
    for (o, h) in out.iter_mut().zip(harmonics) {
        *o = dry * *o + wet * *h;
    }
}

/// The largest magnitude in `samples`, for the meters.
#[multiversion(targets("x86_64+avx2+fma", "x86_64+avx", "x86_64+sse4.1", "aarch64+neon"))]
pub fn peak(samples: &[f32]) -> f32 {
    // A reduction over `f32::max` does not vectorise; an element-wise
    // maximum over lanes does.
    let mut lanes = [0.0f32; 8];
    let chunks = samples.chunks_exact(8);
    let tail = chunks.remainder();
    for chunk in chunks {
        for (lane, &x) in lanes.iter_mut().zip(chunk) {
            *lane = lane.max(x.abs());
        }
    }
    tail.iter()
        .fold(lanes.iter().fold(0.0, |m, &l| m.max(l)), |m, &x| {
            m.max(x.abs())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const FS: f64 = 48_000.0;

    /// Amplitude of the component of `x` at `freq`, over whole periods.
    fn component(x: &[f32], freq: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &v) in x.iter().enumerate() {
            let phase = TAU * freq * n as f64 / FS;
            re += f64::from(v) * phase.cos();
            im += f64::from(v) * phase.sin();
        }
        2.0 * re.hypot(im) / x.len() as f64
    }

    fn sine(freq: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| (amplitude * (TAU * freq * n as f64 / FS).sin()) as f32)
            .collect()
    }

    fn shaper(harmonics: f64, drive_db: f64) -> Shaper {
        Shaper::new(
            &BassSettings {
                harmonics,
                drive_db,
                ..BassSettings::default()
            },
            1.0,
        )
    }

    #[test]
    fn settings_are_held_to_their_ranges() {
        let s = BassSettings {
            amount: 3.0,
            scope_hz: 20.0,
            floor_hz: 90.0,
            harmonics: -1.0,
            drive_db: 80.0,
        }
        .clamped();
        assert_eq!(s.amount, 1.0);
        assert_eq!(s.scope_hz, MIN_SCOPE_HZ);
        assert_eq!(s.floor_hz, MIN_SCOPE_HZ / 2.0, "an octave under the scope");
        assert_eq!(s.harmonics, 0.0);
        assert_eq!(s.drive_db, MAX_DRIVE_DB);
        assert_eq!(BassSettings::default().clamped(), BassSettings::default());
    }

    #[test]
    fn the_crossover_is_fourth_order_linkwitz_riley() {
        let s = BassSettings::default();
        let db = |stages: &[Coefficients], f: f64| {
            stages.iter().map(|c| c.magnitude_db(f, FS)).sum::<f64>()
        };
        let low = s.low_pass(FS);
        let high = s.high_pass(FS);
        assert!((db(&low, s.scope_hz) + 6.02).abs() < 0.01);
        assert!((db(&high, s.floor_hz) + 6.02).abs() < 0.01);
        // 24 dB per octave beyond the corner (1/(1+16) at twice the scope).
        assert!((db(&low, 2.0 * s.scope_hz) + 24.61).abs() < 0.1);
        assert!(db(&low, 10.0).abs() < 0.01 && db(&high, 5_000.0).abs() < 0.01);
    }

    #[test]
    fn a_sine_gets_the_designed_harmonics() {
        // For u = A·sin(wt): u² gives A²/2 at 2w (and DC), u³ gives 3A³/4 at
        // w and A³/4 at 3w.
        for (harmonics, drive_db, amplitude) in
            [(0.0, 0.0, 0.5), (0.3, 6.0, 0.2), (1.0, 12.0, 0.12)]
        {
            let s = shaper(harmonics, drive_db);
            let u = db_to_linear(drive_db) * amplitude;
            let mut x = sine(60.0, amplitude, 48_000);
            shape(&mut x, &s, &s);
            let (even, odd) = (1.0 - harmonics, harmonics);
            for (freq, expected) in [
                (60.0, odd * 0.75 * u.powi(3)),
                (120.0, even * 0.5 * u * u),
                (180.0, odd * 0.25 * u.powi(3)),
            ] {
                if expected < 1e-9 {
                    continue;
                }
                let error = 20.0 * (component(&x, freq) / expected).log10();
                assert!(
                    error.abs() < 0.01,
                    "{freq} Hz at drive {drive_db}: {error} dB off"
                );
            }
        }
    }

    #[test]
    fn the_limit_is_exact_to_the_knee_and_has_no_corner_in_its_slope() {
        for v in [-0.5f32, -0.1, 0.0, 0.3, 0.5] {
            assert_eq!(limit(v), v, "unchanged up to the knee");
        }
        let at = |v: f32| limit(v);
        let step = 1e-3f32;
        let slope = |v: f32| (at(v + step) - at(v)) / step;
        // Slope 1 into the knee, 0 where it levels off, and nowhere a jump.
        assert!((slope(KNEE - 0.01) - 1.0).abs() < 0.01);
        assert!(slope(2.0 - KNEE + 0.05).abs() < 1e-6);
        let mut previous = slope(0.0);
        for n in 1..400 {
            let current = slope(n as f32 * 0.005);
            assert!(current <= previous + 1e-3 && (current - previous).abs() < 0.02);
            previous = current;
        }
        assert_eq!(limit(7.0), 1.0);
        assert_eq!(limit(-7.0), -1.0);
    }

    #[test]
    fn the_shaped_band_stays_within_bounds() {
        let s = shaper(0.5, MAX_DRIVE_DB);
        let mut x = sine(40.0, 1.0, 4800);
        shape(&mut x, &s, &s);
        assert!(x.iter().all(|v| v.abs() <= 1.0 + 1e-6));
        assert_eq!(shaper(0.0, 0.0).wet(), 0.5);
    }

    #[test]
    fn a_change_of_shaper_ramps_across_the_block() {
        let (from, to) = (shaper(0.0, 0.0), shaper(1.0, 12.0));
        let mut x = vec![0.2f32; 256];
        shape(&mut x, &from, &to);
        let mut target = vec![0.2f32; 256];
        shape(&mut target, &to, &to);
        assert!(x.windows(2).all(|w| w[1] > w[0]), "moves steadily");
        assert!(
            (x[255] - target[255]).abs() < 1e-6,
            "arrives on the last frame"
        );
        let mut old = [0.2f32];
        shape(&mut old, &from, &from);
        assert!((x[0] - old[0]).abs() < 0.01, "starts near the old curve");
    }

    #[test]
    fn mixing_ramps_both_gains() {
        let (from, to) = (Shaper::OFF, Shaper::new(&BassSettings::default(), 0.9));
        let mut out = vec![1.0f32; 100];
        mix(&mut out, &vec![1.0; 100], &from, &to);
        assert!((out[0] - 1.0).abs() < 0.01, "starts at the old gains");
        assert!((out[99] - (0.9 + 0.9 * 0.5)).abs() < 1e-6);
        let mut steady = vec![1.0f32; 100];
        mix(&mut steady, &vec![1.0; 100], &to, &to);
        assert!(steady.iter().all(|&v| (v - 1.35).abs() < 1e-6));
    }

    #[test]
    fn off_means_unity_dry_and_no_wet() {
        assert!(Shaper::OFF.is_off());
        assert!(!Shaper::new(&BassSettings::default(), 1.0).is_off());
        let none = BassSettings {
            amount: 0.0,
            ..BassSettings::default()
        };
        assert!(Shaper::new(&none, 1.0).is_off());
        assert!(
            !Shaper::new(&none, 0.9).is_off(),
            "a level change is not off"
        );
    }

    #[test]
    fn peak_covers_every_position() {
        for len in [0, 1, 7, 8, 9, 31, 33] {
            for at in 0..len {
                let mut x = vec![0.1f32; len];
                x[at] = -0.7;
                assert_eq!(peak(&x), 0.7, "length {len}, position {at}");
            }
        }
        assert_eq!(peak(&[]), 0.0);
    }
}
