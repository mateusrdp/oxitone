//! Built-in profiles: Flat, Music, Movie, Game and Voice.
//!
//! Each is a graphic EQ curve given by a few anchor points and interpolated
//! linearly over log frequency to the 32 slider positions. The preamp
//! cancels the largest boost, so a full-scale signal never clips.

use oxitone_dsp::GraphicSettings;
use oxitone_dsp::graphic::{BAND_COUNT, NOMINAL_CENTRES};

use crate::BiquadPlugin;
use crate::groups::ALL;
use crate::plugin::Registry;
use crate::plugins::GraphicEq;
use crate::profile::Profile;

/// Anchor points `(Hz, dB)` of each built-in curve, in ascending frequency.
const CURVES: [(&str, &[(f64, f64)]); 5] = [
    ("Flat", &[]),
    // Warm low end and air on top, mids untouched.
    (
        "Music",
        &[
            (16.0, 5.0),
            (63.0, 4.0),
            (160.0, 1.5),
            (400.0, 0.0),
            (2000.0, 0.0),
            (5000.0, 1.0),
            (10000.0, 3.0),
            (20000.0, 3.5),
        ],
    ),
    // Effects bass plus a dialogue lift.
    (
        "Movie",
        &[
            (16.0, 3.0),
            (50.0, 4.0),
            (125.0, 1.0),
            (250.0, 0.0),
            (1000.0, 1.0),
            (2500.0, 2.5),
            (4000.0, 2.0),
            (8000.0, 0.5),
            (20000.0, 0.0),
        ],
    ),
    // Upper mids, where footsteps and positional cues sit.
    (
        "Game",
        &[
            (16.0, -1.0),
            (63.0, 1.0),
            (250.0, 0.0),
            (1000.0, 0.0),
            (2000.0, 2.0),
            (4000.0, 4.0),
            (6300.0, 3.0),
            (10000.0, 1.0),
            (20000.0, 0.0),
        ],
    ),
    // Speech: rumble removed, presence lifted, sibilance tamed.
    (
        "Voice",
        &[
            (16.0, -12.0),
            (63.0, -9.0),
            (125.0, -3.0),
            (200.0, 0.0),
            (1000.0, 1.0),
            (2500.0, 3.5),
            (5000.0, 2.0),
            (8000.0, 0.0),
            (12500.0, -2.0),
            (20000.0, -3.0),
        ],
    ),
];

/// Names of the built-in profiles, in display order.
pub fn builtin_names() -> impl Iterator<Item = &'static str> {
    CURVES.iter().map(|(name, _)| *name)
}

/// The built-in profiles with their names.
pub fn builtin_profiles(registry: &Registry) -> Vec<(&'static str, Profile)> {
    CURVES
        .iter()
        .map(|(name, anchors)| {
            let mut profile = Profile::flat();
            if !anchors.is_empty() {
                let gains_db = interpolate(anchors);
                let boost = gains_db.iter().copied().fold(0.0, f64::max);
                let settings = GraphicSettings {
                    gains_db,
                    preamp_db: -boost,
                    ..GraphicSettings::default()
                };
                profile
                    .set_group_settings(registry, GraphicEq::INFO.id, ALL, Box::new(settings))
                    .expect("the graphic EQ is a built-in plugin");
            }
            (*name, profile)
        })
        .collect()
}

/// Slider gains from anchors, linear in log frequency, held flat beyond
/// the outermost anchors. Rounded to 0.1 dB, the slider resolution.
fn interpolate(anchors: &[(f64, f64)]) -> [f64; BAND_COUNT] {
    NOMINAL_CENTRES.map(|f| {
        let gain = match anchors.iter().position(|&(af, _)| af >= f) {
            Some(0) => anchors[0].1,
            None => anchors[anchors.len() - 1].1,
            Some(i) => {
                let ((f0, g0), (f1, g1)) = (anchors[i - 1], anchors[i]);
                let t = (f / f0).ln() / (f1 / f0).ln();
                g0 + t * (g1 - g0)
            }
        };
        (gain * 10.0).round() / 10.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation_hits_anchors_and_holds_ends() {
        let g = interpolate(&[(31.5, 2.0), (1000.0, -4.0)]);
        assert_eq!(g[0], 2.0); // 16 Hz, below the first anchor
        assert_eq!(g[3], 2.0); // 31.5 Hz
        assert_eq!(g[18], -4.0); // 1 kHz
        assert_eq!(g[31], -4.0);
        assert!(g[10] < 2.0 && g[10] > -4.0);
    }

    #[test]
    fn builtins_never_boost_above_unity() {
        let registry = Registry::builtin();
        let profiles = builtin_profiles(&registry);
        assert_eq!(
            profiles.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            builtin_names().collect::<Vec<_>>()
        );
        for (name, profile) in &profiles {
            let Some(s) = profile.settings::<GraphicSettings>(GraphicEq::INFO.id, ALL) else {
                assert_eq!(*name, "Flat");
                continue;
            };
            let peak = s.gains_db.iter().copied().fold(f64::MIN, f64::max);
            assert!(peak + s.preamp_db <= 1e-9, "{name}");
            assert!(s.gains_db.iter().all(|g| g.abs() <= s.range_db), "{name}");
        }
    }
}
