//! The noise reduction plugin in a chain: its place, its latency, bypass and
//! settings changes.

use std::sync::Arc;

use oxitone_core::plugins::{METER_VOICE, NoiseReduction, NoiseReductionSettings};
use oxitone_core::{
    Chain, ChainController, ChannelGroups, ChannelLayout, ChannelSettings, Grouping, Meters,
    PipelineKind, Plugin, PluginSettings, Profile, Registry,
};
use oxitone_dsp::noise::PinkNoise;

const FS: f64 = 48_000.0;
const QUANTUM: usize = 256;
const LATENCY: usize = 1440;
const ALL: &str = "all";

fn layout() -> ChannelLayout {
    ChannelLayout::parse("MONO")
}

fn profile(registry: &Registry, strength: Option<f64>) -> Profile {
    let mut profile = Profile::default();
    let id = NoiseReduction::INFO.id;
    if let Some(strength) = strength {
        let settings = NoiseReductionSettings { strength };
        profile
            .set_group_settings(registry, id, ALL, Box::new(settings))
            .unwrap();
        profile.set_bypassed(registry, id, false).unwrap();
    }
    profile
}

/// A 200 Hz sine of amplitude 0.25, continued from frame `at`.
fn sine(at: usize, len: usize) -> Vec<f32> {
    (at..at + len)
        .map(|i| 0.25 * (std::f64::consts::TAU * 200.0 * i as f64 / FS).sin() as f32)
        .collect()
}

fn process(chain: &mut Chain, signal: &mut [f32]) {
    for block in signal.chunks_mut(QUANTUM) {
        chain.process(&mut [block]);
    }
}

fn largest_step(signal: &[f32]) -> f32 {
    signal
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

fn controller(registry: &Arc<Registry>, strength: Option<f64>) -> (ChainController, Arc<Meters>) {
    let meters = Meters::new(registry.len());
    let controller = ChainController::new(
        registry.clone(),
        PipelineKind::Input,
        meters.clone(),
        profile(registry, strength),
    );
    (controller, meters)
}

#[test]
fn the_latency_is_reported_only_while_it_is_on() {
    let registry = Arc::new(Registry::builtin());
    let (mut controller, _) = controller(&registry, None);
    let mut chain = controller.build(FS, 8192, &layout());
    assert_eq!((controller.latency(), chain.latency()), (0, 0));
    let _ = controller.set_profile(profile(&registry, Some(1.0)));
    // Known to the control side before the audio thread has run.
    assert_eq!(controller.latency(), LATENCY);
    process(&mut chain, &mut sine(0, QUANTUM));
    assert_eq!(chain.latency(), LATENCY);
    let _ = controller.set_profile(profile(&registry, None));
    assert_eq!(controller.latency(), 0);
    process(&mut chain, &mut sine(0, QUANTUM));
    assert_eq!(chain.latency(), 0);
}

#[test]
fn bypassed_it_changes_nothing() {
    let registry = Arc::new(Registry::builtin());
    let (mut controller, _) = controller(&registry, None);
    let mut chain = controller.build(FS, 8192, &layout());
    let mut signal = sine(0, 4800);
    process(&mut chain, &mut signal);
    assert_eq!(signal, sine(0, 4800));
}

/// At strength 0 both sides of a switch carry the same tone, so any step is
/// the switch's own.
#[test]
fn switching_and_changing_strength_make_no_click() {
    let registry = Arc::new(Registry::builtin());
    let (mut controller, _) = controller(&registry, None);
    let mut chain = controller.build(FS, 8192, &layout());
    let slope = largest_step(&sine(0, 4800));
    let settings = [Some(0.0), None, Some(0.0), Some(1.0), Some(0.0), None];
    let (mut at, mut last) = (0, 0.0);
    for strength in settings {
        let _ = controller.set_profile(profile(&registry, strength));
        let mut signal = sine(at, 48_000 / 4);
        at += signal.len();
        process(&mut chain, &mut signal);
        signal.insert(0, last);
        last = signal[signal.len() - 1];
        // The crossfade adds its own change per sample to the sine's slope:
        // at most the difference of the two sides over 10 ms.
        assert!(
            largest_step(&signal) <= slope + 0.5 / 480.0 + 1e-4,
            "{strength:?}: {}",
            largest_step(&signal)
        );
    }
}

#[test]
fn switched_on_it_plays_the_delayed_denoised_signal() {
    let registry = Arc::new(Registry::builtin());
    let (mut controller, _) = controller(&registry, None);
    let mut chain = controller.build(FS, 8192, &layout());
    let _ = controller.set_profile(profile(&registry, Some(0.0)));
    let mut signal = sine(0, 24_000);
    process(&mut chain, &mut signal);
    let input = sine(0, 24_000);
    // Unheard at first, then only the delayed path.
    assert_eq!(signal[..LATENCY], input[..LATENCY]);
    let settled = 3 * LATENCY + 960;
    for (n, (&out, &dry)) in signal[settled..]
        .iter()
        .zip(&input[settled - LATENCY..])
        .enumerate()
    {
        assert!((out - dry).abs() < 1e-6, "frame {n}: {out} {dry}");
    }
}

#[test]
fn each_group_has_its_own_strength_and_the_voice_meter_moves() {
    let layout = ChannelLayout::parse("FL,FR");
    let groups = ChannelGroups::new(Grouping::Individual, &layout);
    let settings = [
        NoiseReductionSettings { strength: 0.0 },
        NoiseReductionSettings { strength: 1.0 },
    ];
    let refs: Vec<&dyn PluginSettings> = settings.iter().map(|s| s as _).collect();
    let meters = Meters::new(1);
    let (mut processor, _control) = NoiseReduction.instantiate(
        FS,
        &layout,
        ChannelSettings::Groups {
            groups: &refs,
            channel_group: &groups.channel_group,
        },
        meters.writer(0),
    );
    processor.prepare(FS, QUANTUM, &layout);
    let mut noise = vec![0.0; 48_000];
    PinkNoise::new(1).fill(&mut noise, -20.0);
    let (mut left, mut right) = (noise.clone(), noise);
    for (l, r) in left.chunks_mut(QUANTUM).zip(right.chunks_mut(QUANTUM)) {
        processor.process(&mut [l, r]);
    }
    let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
    // The dry channel keeps the noise (-20 dBFS), the other loses 20 dB.
    assert!(rms(&left[24_000..]) > 0.08);
    assert!(rms(&right[24_000..]) < 0.01, "{}", rms(&right[24_000..]));
    let voice = meters.read(0, METER_VOICE);
    assert!((0.0..=100.0).contains(&voice));
}
