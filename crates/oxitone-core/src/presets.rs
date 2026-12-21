//! Built-in profiles: Flat, Music, Movie, Game and Voice.
//!
//! Each curve is defined once, as a few parametric bands. The graphic EQ
//! gets the same curve by sampling the bands' response at its 32 centres,
//! so either EQ gives the same sound; only the graphic one runs by default.
//! Each EQ's preamp is set so the curve is loudness-neutral (see
//! [`oxitone_dsp::loudness`]): it changes the tonal balance, not the level.
//! On the output, every curve but Flat also runs the limiter, so its boosts
//! cannot clip. Movie runs auto gain, so quiet dialogue comes up, and Movie
//! and Voice run the compressor, so loud and quiet passages come closer.
//! The input also has Microphone, which cleans up and levels a voice without
//! touching its tone.

use oxitone_dsp::graphic::{BAND_COUNT, exact_centre};
use oxitone_dsp::loudness::loudness_change_db;
use oxitone_dsp::response::cascade_db;
use oxitone_dsp::{
    Coefficients, FilterKind, GraphicDesigner, GraphicSettings, ParametricBand, ParametricSettings,
};

use crate::BiquadPlugin;
use crate::groups::ALL;
use crate::plugin::Registry;
use crate::plugins::{
    AutoGain, Compressor, GraphicEq, Limiter, LimiterSettings, Lookahead, NoiseGate,
    NoiseReduction, ParametricEq,
};
use crate::profile::Profile;
use crate::store::PipelineKind;

use FilterKind::{Bell, HighShelf, LowShelf};

/// `(kind, Hz, dB, Q)`.
type Band = (FilterKind, f64, f64, f64);

/// The bands of each built-in curve. They were fitted to the anchor curves
/// of the first release and rounded; each stays within 0.5 dB of it.
const CURVES: [(&str, &[Band]); 5] = [
    ("Flat", &[]),
    // Warm low end and air on top, mids untouched.
    (
        "Music",
        &[(LowShelf, 110.0, 4.9, 0.55), (HighShelf, 6400.0, 3.5, 0.6)],
    ),
    // Effects bass plus a dialogue lift.
    (
        "Movie",
        &[
            (LowShelf, 100.0, 3.0, 0.7),
            (Bell, 45.0, 1.2, 1.1),
            (Bell, 2500.0, 2.4, 0.5),
        ],
    ),
    // Upper mids, where footsteps and positional cues sit.
    (
        "Game",
        &[
            (LowShelf, 20.0, -1.7, 0.6),
            (Bell, 63.0, 1.0, 0.9),
            (Bell, 4200.0, 3.9, 0.65),
        ],
    ),
    // Speech: rumble removed, presence lifted, sibilance tamed.
    (
        "Voice",
        &[
            (LowShelf, 100.0, -9.5, 0.75),
            (LowShelf, 25.0, -3.0, 0.65),
            (Bell, 2700.0, 3.3, 0.55),
            (HighShelf, 10000.0, -3.0, 0.65),
        ],
    ),
];

/// Rate the curves are evaluated at; the responses involved are the same
/// at every common rate within a few hundredths of a dB.
const DESIGN_RATE: f64 = 48_000.0;

/// The input pipeline's own built-in.
const MICROPHONE: &str = "Microphone";

/// Names of pipeline `kind`'s built-in profiles, in display order.
pub fn builtin_names(kind: PipelineKind) -> impl Iterator<Item = &'static str> {
    CURVES
        .iter()
        .map(|(name, _)| *name)
        .chain((kind == PipelineKind::Input).then_some(MICROPHONE))
}

/// Pipeline `kind`'s built-in profiles with their names.
pub fn builtin_profiles(registry: &Registry, kind: PipelineKind) -> Vec<(&'static str, Profile)> {
    let designer = GraphicDesigner::new(DESIGN_RATE);
    let mut profiles: Vec<_> = CURVES
        .iter()
        .map(|(name, bands)| {
            let mut profile = Profile::flat();
            if !bands.is_empty() {
                let (parametric, graphic) = curve_settings(bands, &designer);
                profile
                    .set_group_settings(registry, ParametricEq::INFO.id, ALL, Box::new(parametric))
                    .expect("the parametric EQ is a built-in plugin");
                profile
                    .set_group_settings(registry, GraphicEq::INFO.id, ALL, Box::new(graphic))
                    .expect("the graphic EQ is a built-in plugin");
                if kind == PipelineKind::Output {
                    enable_limiter(&mut profile, registry, name);
                    if *name == "Movie" {
                        enable(&mut profile, registry, AutoGain::INFO.id);
                    }
                    // At its default settings, which are Medium.
                    if matches!(*name, "Movie" | "Voice") {
                        enable(&mut profile, registry, Compressor::INFO.id);
                    }
                }
            }
            (*name, profile)
        })
        .collect();
    if kind == PipelineKind::Input {
        profiles.push((MICROPHONE, microphone(registry)));
    }
    profiles
}

/// Every plugin that serves a voice, each at the input pipeline's defaults.
fn microphone(registry: &Registry) -> Profile {
    let mut profile = Profile::flat();
    for id in [
        NoiseReduction::INFO.id,
        NoiseGate::INFO.id,
        AutoGain::INFO.id,
        Compressor::INFO.id,
        Limiter::INFO.id,
    ] {
        enable(&mut profile, registry, id);
    }
    profile
}

/// Switches the limiter on; Game without lookahead, so with no latency.
fn enable_limiter(profile: &mut Profile, registry: &Registry, name: &str) {
    if name == "Game" {
        let settings = LimiterSettings {
            lookahead: Lookahead::Off,
            ..LimiterSettings::default()
        };
        profile
            .set_group_settings(registry, Limiter::INFO.id, ALL, Box::new(settings))
            .expect("the limiter is a built-in plugin");
    }
    enable(profile, registry, Limiter::INFO.id);
}

fn enable(profile: &mut Profile, registry: &Registry, id: &str) {
    profile
        .set_bypassed(registry, id, false)
        .expect("the plugin is built in");
}

/// Level-matched settings of both EQs for one curve.
fn curve_settings(
    bands: &[Band],
    designer: &GraphicDesigner,
) -> (ParametricSettings, GraphicSettings) {
    let mut parametric = ParametricSettings {
        bands: bands
            .iter()
            .map(|&(kind, freq, gain_db, q)| ParametricBand::new(kind, freq, gain_db, q))
            .collect(),
        preamp_db: 0.0,
    };
    let stages = parametric.coefficients(DESIGN_RATE);
    let mut graphic = GraphicSettings {
        gains_db: sliders_for(&stages),
        ..GraphicSettings::default()
    };
    parametric.preamp_db = neutral_preamp(&stages);
    // The graphic EQ's own realised response, ripple included, sets its preamp.
    graphic.preamp_db = neutral_preamp(&designer.coefficients(&graphic));
    (parametric, graphic)
}

/// Slider gains reproducing `stages`, rounded to the 0.1 dB slider step.
fn sliders_for(stages: &[Coefficients]) -> [f64; BAND_COUNT] {
    std::array::from_fn(|band| {
        let db = cascade_db(stages, exact_centre(band), DESIGN_RATE);
        (db * 10.0).round() / 10.0
    })
}

/// The preamp that cancels the loudness change of `stages`, rounded to
/// 0.1 dB, below what is audible.
fn neutral_preamp(stages: &[Coefficients]) -> f64 {
    let change = loudness_change_db(stages, DESIGN_RATE);
    (-change * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxitone_dsp::response::log_frequencies;

    fn curve(name: &str) -> &'static [Band] {
        CURVES.iter().find(|(n, _)| *n == name).unwrap().1
    }

    #[test]
    fn builtins_are_listed_in_order() {
        let registry = Registry::builtin();
        let profiles = builtin_profiles(&registry, PipelineKind::Output);
        assert_eq!(
            profiles.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            builtin_names(PipelineKind::Output).collect::<Vec<_>>()
        );
        let flat = &profiles[0].1;
        assert!(flat.section(GraphicEq::INFO.id).is_none());
        assert!(flat.section(ParametricEq::INFO.id).is_none());
    }

    #[test]
    fn only_the_graphic_eq_runs() {
        let registry = Registry::builtin();
        let graphic = registry.get(GraphicEq::INFO.id).unwrap();
        let parametric = registry.get(ParametricEq::INFO.id).unwrap();
        for (name, profile) in builtin_profiles(&registry, PipelineKind::Output) {
            assert!(!profile.is_bypassed(graphic), "{name}");
            assert!(profile.is_bypassed(parametric), "{name}");
        }
    }

    #[test]
    fn output_built_ins_run_the_limiter_and_game_without_latency() {
        let registry = Registry::builtin();
        let limiter = registry.get(Limiter::INFO.id).unwrap();
        for (name, profile) in builtin_profiles(&registry, PipelineKind::Output) {
            assert_eq!(profile.is_bypassed(limiter), name == "Flat", "{name}");
            let lookahead = profile
                .settings::<LimiterSettings>(Limiter::INFO.id, ALL)
                .map(|s| s.lookahead);
            assert_eq!(lookahead, (name == "Game").then_some(Lookahead::Off));
        }
        for (name, profile) in builtin_profiles(&registry, PipelineKind::Input) {
            assert_eq!(profile.is_bypassed(limiter), name != MICROPHONE, "{name}");
        }
    }

    #[test]
    fn microphone_runs_the_voice_chain_on_the_input_only() {
        let registry = Registry::builtin();
        assert!(!builtin_names(PipelineKind::Output).any(|n| n == MICROPHONE));
        let (name, profile) = builtin_profiles(&registry, PipelineKind::Input)
            .pop()
            .unwrap();
        assert_eq!(name, MICROPHONE);
        let running: Vec<&str> = profile
            .chain_order(&registry, PipelineKind::Input)
            .iter()
            .map(|&i| registry.iter().nth(i).unwrap())
            .filter(|p| !profile.is_bypassed(*p))
            .map(|p| p.info().id)
            .collect();
        // The equalizer is on, and flat.
        assert!(profile.section(GraphicEq::INFO.id).is_none());
        assert_eq!(
            running,
            [
                "noise_reduction",
                "noise_gate",
                "graphic_eq",
                "auto_gain",
                "compressor",
                "limiter"
            ]
        );
    }

    #[test]
    fn both_eqs_have_the_same_curve_and_no_level_change() {
        let registry = Registry::builtin();
        let designer = GraphicDesigner::new(DESIGN_RATE);
        for (name, profile) in builtin_profiles(&registry, PipelineKind::Output)
            .into_iter()
            .skip(1)
        {
            let p = profile
                .settings::<ParametricSettings>(ParametricEq::INFO.id, ALL)
                .unwrap();
            let g = profile
                .settings::<GraphicSettings>(GraphicEq::INFO.id, ALL)
                .unwrap();
            assert!(g.gains_db.iter().all(|x| x.abs() <= g.range_db), "{name}");

            let p_stages = p.coefficients(DESIGN_RATE);
            let g_stages = designer.coefficients(g);
            for stages in [&p_stages, &g_stages] {
                let change = loudness_change_db(stages, DESIGN_RATE);
                assert!(change.abs() <= 0.05, "{name}: {change} dB");
            }
            // Up to the graphic EQ's ripple between its centres, largest
            // on Voice's steep low cut.
            let mut freqs = [0.0; 200];
            log_frequencies(20.0, 20_000.0, &mut freqs);
            for f in freqs {
                let diff = cascade_db(&p_stages, f, DESIGN_RATE)
                    - cascade_db(&g_stages, f, DESIGN_RATE)
                    - (p.preamp_db - g.preamp_db);
                assert!(diff.abs() < 1.0, "{name} at {f:.0} Hz: {diff} dB");
            }
        }
    }

    #[test]
    fn curves_keep_their_character() {
        let at = |name, f| cascade_db(&curve_stages(curve(name)), f, DESIGN_RATE);
        assert!(at("Music", 40.0) > 4.0 && at("Music", 12_000.0) > 3.0);
        assert!(at("Music", 1000.0).abs() < 0.5);
        assert!(at("Movie", 2500.0) > 2.0);
        assert!(at("Game", 4000.0) > 3.5);
        assert!(at("Voice", 40.0) < -8.0 && at("Voice", 2700.0) > 3.0);
    }

    fn curve_stages(bands: &[Band]) -> Vec<Coefficients> {
        curve_settings(bands, &GraphicDesigner::new(DESIGN_RATE))
            .0
            .bands
            .iter()
            .map(|b| Coefficients::design(&b.spec(), DESIGN_RATE))
            .collect()
    }
}
