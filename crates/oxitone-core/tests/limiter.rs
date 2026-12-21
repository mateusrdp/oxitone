//! The limiter through the plugin interface: groups, latency, and changes
//! without clicks.

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::plugins::{
    Limiter, LimiterSettings, Lookahead, METER_INPUT, METER_OUTPUT, METER_REDUCTION,
};
use oxitone_core::{
    Chain, ChannelLayout, ChannelSettings, Meters, Plugin, PluginControl, PluginSettings,
};

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;

/// The limiter in a chain, with its control and meters. The tone's phase runs
/// on across calls.
struct Rig {
    chain: Chain,
    control: Box<dyn PluginControl>,
    meters: Arc<Meters>,
    time: usize,
}

/// One group per entry of `settings`, channel `c` in group `channel_group[c]`.
fn with<R>(
    groups: Option<(&[LimiterSettings], &[usize])>,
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
    fn new(layout: &str, groups: Option<(&[LimiterSettings], &[usize])>) -> Self {
        let layout = ChannelLayout::parse(layout);
        let meters = Meters::new(1);
        let (processor, control) = with(groups, |s| {
            Limiter.instantiate(FS, &layout, s, meters.writer(0))
        });
        Rig {
            chain: Chain::new(FS, BLOCK, layout, vec![processor]),
            control,
            meters,
            time: 0,
        }
    }

    fn apply(&mut self, groups: Option<(&[LimiterSettings], &[usize])>) {
        with(groups, |s| self.control.apply(s));
    }

    /// A 1 kHz tone with the given amplitude on each channel, in blocks.
    fn tone(&mut self, amplitudes: &[f32], blocks: usize) -> Vec<Vec<f32>> {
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
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn settings(ceiling_db: f64, lookahead: Lookahead) -> LimiterSettings {
    LimiterSettings {
        ceiling_db,
        lookahead,
        ..LimiterSettings::default()
    }
}

#[test]
fn a_group_is_limited_as_one_and_the_lfe_on_its_own() {
    let s = [settings(-6.0, Lookahead::Ms2)];
    let mut rig = Rig::new("FL,FR,LFE", Some((&s, &[0, 0, 0])));
    // Loud LFE: it is held, and turns nothing else down.
    let out = rig.tone(&[0.2, 0.1, 1.0], 8);
    let tail = |c: usize| peak(&out[c][4 * BLOCK..]);
    assert!((tail(0) - 0.2).abs() < 1e-3);
    assert!((tail(1) - 0.1).abs() < 1e-3);
    assert!((tail(2) - linear(-6.0)).abs() < 2e-3);
    // Loud main channel: the other main follows it, the LFE does not.
    let out = rig.tone(&[1.0, 0.1, 0.2], 40);
    let tail = |c: usize| peak(&out[c][36 * BLOCK..]);
    assert!((tail(0) - linear(-6.0)).abs() < 2e-3);
    assert!((tail(1) - 0.1 * linear(-6.0)).abs() < 1e-3);
    assert!((tail(2) - 0.2).abs() < 1e-3);
}

#[test]
fn channel_groups_keep_their_own_ceilings_and_share_the_longest_lookahead() {
    let s = [
        settings(-6.0, Lookahead::Off),
        settings(-12.0, Lookahead::Ms5),
    ];
    let mut rig = Rig::new("FL,FR", Some((&s, &[0, 1])));
    assert_eq!(rig.control.latency(), 240);
    assert_eq!(rig.chain.latency(), 240);
    let out = rig.tone(&[1.0, 1.0], 8);
    assert!((peak(&out[0][4 * BLOCK..]) - linear(-6.0)).abs() < 2e-3);
    assert!((peak(&out[1][4 * BLOCK..]) - linear(-12.0)).abs() < 2e-3);
}

#[test]
fn latency_follows_lookahead_and_bypass() {
    let mut rig = Rig::new("FL,FR", None);
    assert_eq!(rig.control.latency(), 0);
    for (lookahead, frames) in [
        (Lookahead::Ms2, 96),
        (Lookahead::Ms5, 240),
        (Lookahead::Off, 0),
        (Lookahead::Ms2, 96),
    ] {
        rig.apply(Some((&[settings(-1.0, lookahead)], &[0, 0])));
        assert_eq!(rig.control.latency(), frames, "before the audio thread");
        rig.tone(&[0.1, 0.1], 2);
        assert_eq!(rig.chain.latency(), frames);
    }
    rig.apply(None);
    assert_eq!(rig.control.latency(), 0);
    rig.tone(&[0.1, 0.1], 2);
    assert_eq!(rig.chain.latency(), 0);
}

#[test]
fn bypassed_it_leaves_the_signal_bit_identical() {
    let mut rig = Rig::new("FL,FR", None);
    let out = rig.tone(&[2.0, 2.0], 4);
    let again = (0..4 * BLOCK)
        .map(|i| 2.0 * (TAU * 1000.0 * i as f32 / FS as f32).sin())
        .collect::<Vec<_>>();
    assert_eq!(out[0], again);
}

#[test]
fn changes_do_not_click() {
    let base = settings(-12.0, Lookahead::Ms2);
    let steps: [Option<LimiterSettings>; 10] = [
        Some(base),
        Some(settings(-3.0, Lookahead::Ms2)),
        Some(settings(-18.0, Lookahead::Ms2)),
        Some(settings(-12.0, Lookahead::Ms5)),
        Some(settings(-12.0, Lookahead::Off)),
        Some(LimiterSettings {
            true_peak: true,
            auto_release: true,
            ..base
        }),
        Some(LimiterSettings {
            release_ms: 1000.0,
            ..base
        }),
        None,
        Some(base),
        None,
    ];
    // The dry tone's own largest step; limiting only lowers it.
    let amplitude = 0.9;
    let slope = amplitude * TAU * 1000.0 / FS as f32;
    let mut rig = Rig::new("FL,FR", None);
    let mut out = rig.tone(&[amplitude; 2], 2)[0].clone();
    for step in &steps {
        rig.apply(
            step.as_ref()
                .map(|s| (std::slice::from_ref(s), &[0, 0][..])),
        );
        out.extend_from_slice(&rig.tone(&[amplitude; 2], 4)[0]);
    }
    let worst = largest_step(&out);
    assert!(worst <= slope * 1.05, "{worst} against {slope}");
}

#[test]
fn a_new_lookahead_keeps_the_ceiling_while_it_takes_over() {
    let mut rig = Rig::new("FL,FR", Some((&[settings(-6.0, Lookahead::Ms2)], &[0, 0])));
    rig.tone(&[1.5; 2], 4);
    for lookahead in Lookahead::ALL.into_iter().cycle().take(9) {
        rig.apply(Some((&[settings(-6.0, lookahead)], &[0, 0])));
        let out = rig.tone(&[1.5; 2], 2);
        assert!(peak(&out[0]) <= linear(-6.0) * 1.000_001);
    }
}

#[test]
fn meters_show_input_reduction_and_output() {
    let mut rig = Rig::new("FL,FR", Some((&[settings(-6.0, Lookahead::Ms2)], &[0, 0])));
    rig.tone(&[1.0, 0.5], 8);
    assert!(rig.meters.read(0, METER_INPUT).abs() < 0.01);
    assert!((rig.meters.read(0, METER_REDUCTION) + 6.0).abs() < 0.05);
    assert!((rig.meters.read(0, METER_OUTPUT) + 6.0).abs() < 0.05);
}
