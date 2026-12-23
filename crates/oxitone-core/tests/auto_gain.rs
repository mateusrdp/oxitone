//! Auto gain through the plugin interface: groups, changes without clicks,
//! meters and carrying on in a rebuilt chain.

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::groups::ALL;
use oxitone_core::plugins::{
    AutoGain, AutoGainSettings, METER_APPLIED, METER_LOUDNESS, Speed, Target,
};
use oxitone_core::{
    Chain, ChainController, ChannelLayout, ChannelSettings, Meters, PipelineKind, Plugin,
    PluginControl, PluginSettings, Profile, Registry,
};

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;

/// Auto gain in a chain, with its control and meters. The tone's phase runs
/// on across calls.
struct Rig {
    chain: Chain,
    control: Box<dyn PluginControl>,
    meters: Arc<Meters>,
    layout: ChannelLayout,
    time: usize,
}

/// One group per entry of `settings`, channel `c` in group `channel_group[c]`.
fn with<R>(
    groups: Option<(&[AutoGainSettings], &[usize])>,
    f: impl FnOnce(ChannelSettings<'_>) -> R,
) -> R {
    match groups {
        None => f(ChannelSettings::Bypassed),
        Some((settings, channel_group)) => {
            let refs: Vec<&dyn PluginSettings> =
                settings.iter().map(|s| s as &dyn PluginSettings).collect();
            f(ChannelSettings::Groups {
                groups: &refs,
                channel_group,
            })
        }
    }
}

impl Rig {
    fn new(layout: &str, groups: Option<(&[AutoGainSettings], &[usize])>) -> Self {
        Rig::with_meters(layout, groups, Meters::new(1))
    }

    fn with_meters(
        layout: &str,
        groups: Option<(&[AutoGainSettings], &[usize])>,
        meters: Arc<Meters>,
    ) -> Self {
        let layout = ChannelLayout::parse(layout);
        let (processor, control) = with(groups, |s| {
            AutoGain.instantiate(FS, &layout, s, meters.writer(0))
        });
        Rig {
            chain: Chain::new(FS, BLOCK, layout.clone(), vec![processor]),
            control,
            meters,
            layout,
            time: 0,
        }
    }

    fn apply(&mut self, groups: Option<(&[AutoGainSettings], &[usize])>) {
        with(groups, |s| self.control.apply(s));
    }

    /// A 1 kHz tone with the given amplitude on each channel, in blocks.
    fn tone(&mut self, amplitudes: &[f32], seconds: f64) -> Vec<Vec<f32>> {
        assert_eq!(amplitudes.len(), self.layout.channels());
        let blocks = (seconds * FS) as usize / BLOCK;
        let mut data: Vec<Vec<f32>> = amplitudes
            .iter()
            .map(|a| {
                (0..blocks * BLOCK)
                    .map(|i| a * (TAU * 1000.0 * (self.time + i) as f32 / FS as f32).sin())
                    .collect()
            })
            .collect();
        self.time += blocks * BLOCK;
        for start in (0..blocks * BLOCK).step_by(BLOCK) {
            let mut slices: Vec<&mut [f32]> = data
                .iter_mut()
                .map(|c| &mut c[start..start + BLOCK])
                .collect();
            self.chain.process(&mut slices);
        }
        data
    }

    fn gain(&self) -> f32 {
        self.meters.read(0, METER_APPLIED)
    }
}

fn settings(target: Target) -> AutoGainSettings {
    AutoGainSettings {
        target,
        speed: Speed::Fast,
        ..AutoGainSettings::default()
    }
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// A stereo 1 kHz tone of this amplitude reads about -26 LUFS.
const AMPLITUDE: f32 = 0.05;

#[test]
fn meters_show_the_input_loudness_and_the_gain_and_no_latency_is_added() {
    let mut rig = Rig::new("FL,FR", Some((&[settings(Target::Normal)], &[0, 0])));
    rig.tone(&[AMPLITUDE; 2], 6.0);
    // A 1 kHz tone on two channels reads its peak level in dB.
    let loudness = rig.meters.read(0, METER_LOUDNESS);
    assert!(
        (loudness - 20.0 * AMPLITUDE.log10()).abs() < 0.1,
        "{loudness}"
    );
    assert!((rig.gain() - (-18.0 - loudness)).abs() < 0.1);
    assert_eq!(rig.control.latency(), 0);
    assert_eq!(rig.chain.latency(), 0);
}

#[test]
fn channel_groups_keep_their_own_targets() {
    // The loud target needs more than the default 12 dB.
    let s = [Target::Quiet, Target::Loud].map(|target| AutoGainSettings {
        max_boost_db: 30.0,
        ..settings(target)
    });
    let mut rig = Rig::new("FL,FR", Some((&s, &[0, 1])));
    let out = rig.tone(&[AMPLITUDE; 2], 8.0);
    let peak = |c: usize| {
        out[c][out[c].len() - BLOCK..]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    // One channel on its own reads 3 dB under the pair.
    let ratio = 20.0 * (peak(1) / peak(0)).log10();
    assert!((ratio - 9.0).abs() < 0.2, "{ratio}");
}

#[test]
fn the_rear_pair_of_a_layout_without_sides_is_its_surround() {
    let loudness = |layout: &str| {
        let channels = layout.split(',').count();
        let mut rig = Rig::new(
            layout,
            Some((&[settings(Target::Normal)], &vec![0; channels])),
        );
        // Sound on the rear left only.
        let mut amplitudes = vec![0.0; channels];
        let rear = layout.split(',').position(|p| p == "RL").unwrap();
        amplitudes[rear] = AMPLITUDE;
        rig.tone(&amplitudes, 2.0);
        rig.meters.read(0, METER_LOUDNESS)
    };
    let weighted = loudness("FL,FR,FC,LFE,RL,RR") - loudness("FL,FR,FC,LFE,RL,RR,SL,SR");
    assert!((weighted - 1.5).abs() < 0.05, "{weighted}");
}

#[test]
fn bypassed_it_leaves_the_signal_bit_identical() {
    let mut rig = Rig::new("FL,FR", None);
    let out = rig.tone(&[AMPLITUDE; 2], 1.0);
    let mut fresh = Rig::new("FL,FR", None);
    fresh.chain = Chain::new(FS, BLOCK, fresh.layout.clone(), Vec::new());
    assert_eq!(out, fresh.tone(&[AMPLITUDE; 2], 1.0));
}

#[test]
fn changes_do_not_click() {
    let base = settings(Target::Normal);
    let steps: [Option<(Vec<AutoGainSettings>, [usize; 2])>; 7] = [
        Some((vec![base], [0, 0])),
        Some((vec![settings(Target::Loud)], [0, 0])),
        Some((
            vec![AutoGainSettings {
                max_boost_db: 0.0,
                ..base
            }],
            [0, 0],
        )),
        Some((vec![base, settings(Target::Quiet)], [0, 1])),
        None,
        Some((vec![base], [0, 0])),
        None,
    ];
    let mut rig = Rig::new("FL,FR", None);
    let mut out = rig.tone(&[AMPLITUDE; 2], 1.0)[0].clone();
    for step in &steps {
        rig.apply(step.as_ref().map(|(s, g)| (s.as_slice(), &g[..])));
        // 141 blocks: every change then lands at 0.87 of the tone's peak,
        // where a hard switch of gain shows as a step.
        out.extend_from_slice(&rig.tone(&[AMPLITUDE; 2], 3.01)[0]);
    }
    // The tone's own largest step at the highest gain reached, +12 dB.
    let slope = 4.0 * AMPLITUDE * TAU * 1000.0 / FS as f32;
    let worst = largest_step(&out);
    assert!(worst <= slope * 1.05, "{worst} against {slope}");
}

#[test]
fn a_rebuilt_chain_carries_on_from_the_gain_in_use() {
    let s = [settings(Target::Normal)];
    let groups = Some((&s[..], &[0, 0][..]));
    let meters = Meters::new(1);
    let mut old = Rig::with_meters("FL,FR", groups, meters.clone());
    old.tone(&[AMPLITUDE; 2], 6.0);
    let gain = old.gain();
    assert!(gain > 7.0);

    let mut new = Rig::with_meters("FL,FR", groups, meters.clone());
    new.tone(&[AMPLITUDE; 2], 0.1);
    assert!((new.gain() - gain).abs() < 0.01);

    // Switched off in between, the next one starts from 0 dB.
    new.apply(None);
    new.tone(&[AMPLITUDE; 2], 0.5);
    let mut fresh = Rig::with_meters("FL,FR", groups, meters);
    fresh.tone(&[AMPLITUDE; 2], 0.1);
    assert_eq!(fresh.gain(), 0.0);
}

#[test]
fn the_volume_ahead_of_the_chain_reaches_running_and_later_chains() {
    let registry = Arc::new(Registry::builtin());
    let id = AutoGain::INFO.id;
    let index = registry.index_of(id).unwrap();
    let mut profile = Profile::flat();
    let settings = Box::new(settings(Target::Normal));
    profile
        .set_group_settings(&registry, id, ALL, settings)
        .unwrap();
    profile.set_bypassed(&registry, id, false).unwrap();
    let meters = Meters::new(registry.iter().count());
    let mut controller = ChainController::new(
        registry.clone(),
        PipelineKind::Output,
        meters.clone(),
        profile,
    );
    let layout = ChannelLayout::parse("FL,FR");
    // The meter shows the level before the volume.
    let loudness = |chain: &mut Chain, volume: f32| {
        for block in 0..200 {
            let mut data = vec![0.0; BLOCK];
            for (i, s) in data.iter_mut().enumerate() {
                let t = (block * BLOCK + i) as f32 / FS as f32;
                *s = volume * AMPLITUDE * (TAU * 1000.0 * t).sin();
            }
            chain.process(&mut [&mut data.clone(), &mut data]);
        }
        meters.read(index, METER_LOUDNESS)
    };
    let expected = 20.0 * AMPLITUDE.log10();
    controller.set_source_volume(0.1);
    let mut first = controller.build(FS, BLOCK, &layout);
    assert!((loudness(&mut first, 0.1) - expected).abs() < 0.1);
    controller.set_source_volume(0.5);
    assert!((loudness(&mut first, 0.5) - expected).abs() < 0.1);
}

#[test]
fn a_rebuilt_chain_carries_on_from_each_groups_own_gain() {
    let s = [Target::Quiet, Target::Loud].map(|target| AutoGainSettings {
        max_boost_db: 30.0,
        ..settings(target)
    });
    let meters = Meters::new(1);
    let mut old = Rig::with_meters("FL,FR", Some((&s, &[0, 1])), meters.clone());
    let end = |out: &[Vec<f32>], c: usize| {
        let tail = &out[c][out[c].len() - BLOCK..];
        20.0 * tail.iter().fold(0.0f32, |m, s| m.max(s.abs())).log10()
    };
    let before = old.tone(&[AMPLITUDE; 2], 8.0);
    assert!(end(&before, 1) - end(&before, 0) > 8.0);

    let mut new = Rig::with_meters("FL,FR", Some((&s, &[0, 1])), meters.clone());
    let after = new.tone(&[AMPLITUDE; 2], 0.05);
    for c in 0..2 {
        assert!((end(&after, c) - end(&before, c)).abs() < 0.05);
    }

    // By position, not by index: the right channel comes first here.
    let mut turned = Rig::with_meters("FR,FL", Some((&s, &[1, 0])), meters);
    let after = turned.tone(&[AMPLITUDE; 2], 0.05);
    assert!((end(&after, 0) - end(&before, 1)).abs() < 0.05);
}
