//! The chain controller driving a running chain: profile switches, bypass
//! and channel groups, observed on the processed audio.

use std::f64::consts::TAU;
use std::sync::Arc;
use std::time::Instant;

use oxitone_core::Meters;
use oxitone_core::controller::ChainController;
use oxitone_core::groups::ALL;
use oxitone_core::plugins::{GraphicEq, ParametricEq};
use oxitone_core::presets::builtin_profiles;
use oxitone_core::processor::{REORDER_FADE_SECONDS, REORDER_WARMUP_SECONDS};
use oxitone_core::{BiquadPlugin, Chain, ChannelLayout, Grouping, PipelineKind, Profile, Registry};
use oxitone_dsp::{FilterKind, GraphicSettings, ParametricBand, ParametricSettings};

const FS: f64 = 48_000.0;
const BLOCK: usize = 256;

/// Feeds a sine to every channel and records the output.
struct Runner {
    chain: Box<Chain>,
    /// Chains handed back, as the audio thread retires them.
    retired: usize,
    freq: f64,
    amplitude: f64,
    frame: usize,
    buffers: Vec<Vec<f32>>,
}

impl Runner {
    fn new(chain: Box<Chain>, freq: f64, amplitude: f64) -> Self {
        let channels = chain.layout().channels();
        Runner {
            chain,
            retired: 0,
            freq,
            amplitude,
            frame: 0,
            buffers: vec![vec![0.0; BLOCK]; channels],
        }
    }

    /// Processes `blocks` blocks, returning each channel's output.
    fn run(&mut self, blocks: usize) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::with_capacity(blocks * BLOCK); self.buffers.len()];
        for _ in 0..blocks {
            for buffer in &mut self.buffers {
                for (i, s) in buffer.iter_mut().enumerate() {
                    let t = (self.frame + i) as f64 / FS;
                    *s = (self.amplitude * (TAU * self.freq * t).sin()) as f32;
                }
            }
            self.frame += BLOCK;
            let mut slices: Vec<&mut [f32]> = self.buffers.iter_mut().map(|b| &mut b[..]).collect();
            self.chain.process(&mut slices);
            self.retired += usize::from(self.chain.take_finished().is_some());
            for (o, b) in out.iter_mut().zip(&self.buffers) {
                o.extend_from_slice(b);
            }
        }
        out
    }
}

impl Runner {
    /// Runs block by block until the output ends near its peak, where
    /// switching chains abruptly would jump the furthest.
    fn run_to_peak(&mut self) -> Vec<Vec<f32>> {
        let steady = peak(&self.run(4)[0]);
        loop {
            let out = self.run(1);
            if out[0].last().unwrap().abs() >= 0.8 * steady {
                return out;
            }
        }
    }

    /// Switches to `next` as the filter's process callback does.
    fn replace(&mut self, next: Box<Chain>) {
        let previous = std::mem::replace(&mut self.chain, next);
        self.retired += usize::from(self.chain.adopt(previous).is_some());
    }
}

fn max_step(signal: &[f32]) -> f32 {
    signal
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// `next` preceded by the last sample of `previous`, so that a step at the
/// boundary between two runs counts.
fn joined(previous: &[f32], next: &[f32]) -> Vec<f32> {
    previous.last().into_iter().chain(next).copied().collect()
}

fn peak(signal: &[f32]) -> f32 {
    signal.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

fn boost_profile(registry: &Registry) -> Profile {
    let mut profile = Profile::flat();
    let mut graphic = GraphicSettings::default();
    graphic.gains_db[8..=10].fill(12.0);
    profile
        .set_group_settings(registry, GraphicEq::INFO.id, ALL, Box::new(graphic))
        .unwrap();
    let parametric = ParametricSettings {
        bands: vec![ParametricBand::new(FilterKind::Bell, 100.0, 6.0, 1.0)],
        // An instant gain change: without a crossfade it would step at once.
        preamp_db: 6.0,
    };
    profile
        .set_group_settings(registry, ParametricEq::INFO.id, ALL, Box::new(parametric))
        .unwrap();
    profile
        .set_bypassed(registry, ParametricEq::INFO.id, false)
        .unwrap();
    profile
}

#[test]
fn switching_profiles_while_running_is_click_free() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("FL,FR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        Profile::flat(),
    );
    let mut runner = Runner::new(controller.build(FS, 1024, &layout), 100.0, 0.1);

    let before = runner.run(40);
    assert!(controller.set_profile(boost_profile(&registry)).is_none());
    let during = runner.run(8);
    let after = runner.run(40);

    // About +24 dB at 100 Hz once settled.
    let gain = peak(&after[0][after[0].len() / 2..]) / 0.1;
    assert!((14.0..18.0).contains(&gain), "gain {gain}");
    // A sine's largest sample step is about 2π f/fs times its amplitude,
    // which bounds a click-free output by the louder steady state. A hard
    // switch jumps by the preamp's share of the sample value (about 0.09
    // here); this test fails with the crossfade disabled.
    let bound = max_step(&before[0]).max(max_step(&after[0][BLOCK * 20..])) * 1.05;
    assert!(
        max_step(&during[0]) <= bound,
        "{} > {bound}",
        max_step(&during[0])
    );

    // Back to flat, bypassing in between: still bounded.
    let mut bypassed = boost_profile(&registry);
    bypassed
        .set_bypassed(&registry, GraphicEq::INFO.id, true)
        .unwrap();
    assert!(controller.set_profile(bypassed).is_none());
    let during = runner.run(8);
    assert!(max_step(&during[0]) <= bound);
    assert!(controller.set_profile(Profile::flat()).is_none());
    let settled = runner.run(20);
    assert!((peak(&settled[1][BLOCK * 10..]) - 0.1).abs() < 1e-3);
}

#[test]
fn reordering_while_running_is_click_free() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("FL,FR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        boost_profile(&registry),
    );
    let mut runner = Runner::new(controller.build(FS, 1024, &layout), 100.0, 0.1);
    let settled = runner.run(40);
    let bound = max_step(&settled[0][BLOCK * 20..]) * 1.05;
    let before = runner.run_to_peak();

    let mut reordered = controller.profile().clone();
    reordered.move_plugin(&registry, PipelineKind::Output, 1, 0);
    let chain = controller
        .set_profile(reordered.clone())
        .expect("a new order needs a new chain");
    runner.replace(chain);
    assert_eq!(runner.retired, 0, "the old chain runs during the fade");
    let switch = (REORDER_WARMUP_SECONDS + REORDER_FADE_SECONDS) * FS;
    let during = joined(&before[0], &runner.run(switch as usize / BLOCK + 2)[0]);
    assert!(
        max_step(&during) <= bound,
        "{} > {bound}",
        max_step(&during)
    );
    assert_eq!(runner.retired, 1, "retired once the fade ended");
    // No level dip either: a new chain faded in from cold dips about 3 dB
    // here while its low filters build up; warmed up first, it matches.
    let steady = peak(&settled[0][BLOCK * 20..]);
    let lowest = during.chunks(480).map(peak).fold(f32::MAX, f32::min);
    assert!(lowest >= 0.99 * steady, "dipped to {}", lowest / steady);

    // The EQs are linear, so the order leaves the steady state unchanged.
    let after = runner.run(20);
    let level = |s: &[f32]| peak(&s[s.len() / 2..]);
    assert!((level(&after[0]) - level(&settled[0])).abs() < 1e-3);

    // Settings edits in the new order still reach the new chain in place.
    let mut edited = reordered.clone();
    edited
        .set_bypassed(&registry, ParametricEq::INFO.id, true)
        .unwrap();
    assert!(controller.set_profile(edited).is_none());

    // The same switch without a crossfade starts the filters from empty
    // state mid-signal and clicks: the bound above detects it.
    let mut hard = Runner::new(controller.build(FS, 1024, &layout), 100.0, 0.1);
    hard.run(40);
    let warm = hard.run_to_peak();
    hard.replace(controller.build(FS, 1024, &layout));
    let switched = hard.run(4);
    assert!(
        max_step(&joined(&warm[0], &switched[0])) > bound,
        "a hard switch must be detected"
    );
}

#[test]
fn new_chains_start_in_the_profile_state() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("MONO");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        boost_profile(&registry),
    );
    let mut runner = Runner::new(controller.build(FS, 1024, &layout), 100.0, 0.1);
    let out = runner.run(10);
    // No fade-in from flat: full gain right after the filters' transient.
    let gain = peak(&out[0][BLOCK * 4..]) / 0.1;
    assert!((14.0..18.0).contains(&gain), "gain {gain}");
}

#[test]
fn output_gain_applies_to_running_and_later_chains() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("FL,FR");
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        Profile::flat(),
    );
    controller.set_output_gain(0.5);
    let mut runner = Runner::new(controller.build(FS, 1024, &layout), 1000.0, 0.1);
    // A chain built after the change starts at it, without a fade-in.
    let out = runner.run(4);
    assert!((peak(&out[0][..BLOCK]) / 0.1 - 0.5).abs() < 1e-3);

    controller.set_output_gain(2.0);
    let out = runner.run(4);
    assert!((peak(&out[1][BLOCK * 2..]) / 0.1 - 2.0).abs() < 1e-3);
}

#[test]
fn split_groups_process_channels_independently() {
    let registry = Arc::new(Registry::builtin());
    let layout = ChannelLayout::parse("FL,FR,FC,LFE");
    let mut profile = Profile::flat();
    profile.set_grouping(Grouping::Individual, &layout);
    let cut = ParametricSettings {
        bands: vec![ParametricBand::new(FilterKind::Bell, 1000.0, -12.0, 1.0)],
        preamp_db: 0.0,
    };
    profile
        .set_group_settings(
            &registry,
            ParametricEq::INFO.id,
            "FR",
            Box::new(cut.clone()),
        )
        .unwrap();
    profile
        .set_group_settings(&registry, ParametricEq::INFO.id, "lfe", Box::new(cut))
        .unwrap();
    profile
        .set_bypassed(&registry, ParametricEq::INFO.id, false)
        .unwrap();

    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        Meters::new(registry.len()),
        profile,
    );
    let mut runner = Runner::new(controller.build(FS, 1024, &layout), 1000.0, 0.5);
    let out = runner.run(40);
    let level = |c: usize| peak(&out[c][BLOCK * 20..]) / 0.5;
    assert!((level(0) - 1.0).abs() < 0.01);
    assert!((level(1) - 0.251).abs() < 0.01);
    assert!((level(2) - 1.0).abs() < 0.01);
    // LFE has no group of its own; it falls back to the "lfe" role group.
    assert!((level(3) - 0.251).abs() < 0.01);
}

/// Control-side cost of applying a profile. Run with
/// `cargo test --release -p oxitone-core --test chain -- --ignored --nocapture`.
#[test]
#[ignore = "measurement"]
fn profile_apply_timing() {
    let registry = Arc::new(Registry::builtin());
    let presets = builtin_profiles(&registry, PipelineKind::Output);
    let music = presets
        .iter()
        .find(|(n, _)| *n == "Music")
        .unwrap()
        .1
        .clone();
    for (channels, layout) in [
        (2, "FL,FR"),
        (6, "FL,FR,FC,LFE,RL,RR"),
        (8, "FL,FR,FC,LFE,RL,RR,SL,SR"),
    ] {
        let layout = ChannelLayout::parse(layout);
        for grouping in [Grouping::Linked, Grouping::Individual] {
            let mut a = music.clone();
            a.set_grouping(grouping, &layout);
            // Distinct settings per group, so every group is solved.
            let mut b = a.clone();
            for (i, key) in oxitone_core::ChannelGroups::new(grouping, &layout)
                .keys
                .iter()
                .enumerate()
            {
                let mut g = GraphicSettings::default();
                g.gains_db.iter_mut().enumerate().for_each(|(k, v)| {
                    *v = ((k * 7 + i * 3) % 13) as f64 - 6.0;
                });
                b.set_group_settings(&registry, GraphicEq::INFO.id, key, Box::new(g))
                    .unwrap();
            }
            let mut controller = ChainController::new(
                registry.clone(),
                PipelineKind::Output,
                Meters::new(registry.len()),
                a.clone(),
            );
            let build = Instant::now();
            let _chain = controller.build(FS, 1024, &layout);
            let build = build.elapsed();
            let rounds = 200;
            let start = Instant::now();
            for i in 0..rounds {
                let _ = controller.set_profile(if i % 2 == 0 { b.clone() } else { a.clone() });
            }
            let apply = start.elapsed() / rounds;
            println!("{channels} ch {grouping:?}: build {build:?}, apply {apply:?}");
        }
    }
}

#[test]
fn one_broken_sample_does_not_silence_any_plugin() {
    let registry = Arc::new(Registry::builtin());
    for bad in [f32::NAN, f32::INFINITY, 1e38] {
        for kind in PipelineKind::ALL {
            let mut profile = Profile::flat();
            for plugin in registry.iter() {
                let id = plugin.info().id;
                profile.set_bypassed(&registry, id, false).unwrap();
            }
            let bands = ParametricSettings {
                bands: vec![ParametricBand::new(FilterKind::Bell, 1000.0, 3.0, 1.0)],
                preamp_db: 0.0,
            };
            let id = "parametric_eq";
            let settings = Box::new(bands);
            profile
                .set_group_settings(&registry, id, ALL, settings)
                .unwrap();
            let meters = Meters::new(registry.len());
            let mut controller = ChainController::new(registry.clone(), kind, meters, profile);
            let mut chain = controller.build(FS, BLOCK, &ChannelLayout::parse("FL,FR"));
            let mut last = [0.0f32; BLOCK];
            for block in 0..200 {
                let mut left: [f32; BLOCK] = std::array::from_fn(|i| {
                    let t = (block * BLOCK + i) as f64 / FS;
                    0.3 * (TAU * 300.0 * t).sin() as f32
                });
                let mut right = left;
                if block == 20 {
                    left[7] = bad;
                }
                chain.process(&mut [&mut left, &mut right]);
                assert!(left.iter().all(|s| s.is_finite() && s.abs() < 10.0));
                last = left;
            }
            let peak = last.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            // Noise reduction takes most of a steady tone away.
            assert!(kind == PipelineKind::Input || peak > 0.05, "{bad} {peak}");
        }
    }
}
