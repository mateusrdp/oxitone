//! The compressor through the plugin interface: amounts, make-up gain,
//! changes without clicks, groups, volume and meters.

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::plugins::{
    Amount, Compressor, CompressorSettings, Detector, MAKEUP_REFERENCE_DBFS, METER_COMPRESSION,
    METER_DETECTED, METER_TOTAL_GAIN,
};
use oxitone_core::{
    Chain, ChannelLayout, ChannelSettings, Meters, Plugin, PluginControl, PluginSettings,
};

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;

struct Rig {
    chain: Chain,
    control: Box<dyn PluginControl>,
    meters: Arc<Meters>,
    time: usize,
}

type Groups<'a> = Option<(&'a [CompressorSettings], &'a [usize])>;

fn with<R>(groups: Groups<'_>, f: impl FnOnce(ChannelSettings<'_>) -> R) -> R {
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
    fn new(layout: &str, groups: Groups<'_>) -> Self {
        let layout = ChannelLayout::parse(layout);
        let meters = Meters::new(1);
        let (processor, control) = with(groups, |s| {
            Compressor.instantiate(FS, &layout, s, meters.writer(0))
        });
        Rig {
            chain: Chain::new(FS, BLOCK, layout, vec![processor]),
            control,
            meters,
            time: 0,
        }
    }

    fn apply(&mut self, groups: Groups<'_>) {
        with(groups, |s| self.control.apply(s));
    }

    /// A tone of `hz` with the given amplitude on each channel, in blocks;
    /// its phase runs on across calls.
    fn tone(&mut self, hz: f32, amplitudes: &[f32], blocks: usize) -> Vec<Vec<f32>> {
        let mut data: Vec<Vec<f32>> = amplitudes
            .iter()
            .map(|a| {
                (0..blocks * BLOCK)
                    .map(|i| a * (TAU * hz * (self.time + i) as f32 / FS as f32).sin())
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

    fn meter(&self, slot: usize) -> f32 {
        self.meters.read(0, slot)
    }
}

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, s| m.max(s.abs()))
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// The level the RMS detector reads for a sine of amplitude `a`.
fn rms_db(a: f32) -> f32 {
    db(a) - 3.0103
}

#[test]
fn the_default_is_medium_and_each_amount_is_recognised() {
    let mut settings = CompressorSettings::default();
    assert_eq!(Amount::of(&settings), Some(Amount::Medium));
    for amount in Amount::ALL {
        amount.apply(&mut settings);
        assert_eq!(Amount::of(&settings), Some(amount));
    }
    settings.ratio = 7.0;
    assert_eq!(Amount::of(&settings), None);
}

#[test]
fn automatic_make_up_leaves_the_reference_level_where_it_was() {
    for amount in Amount::ALL {
        let mut s = CompressorSettings::default();
        amount.apply(&mut s);
        let out = MAKEUP_REFERENCE_DBFS + s.curve().gain_db(MAKEUP_REFERENCE_DBFS);
        assert!((out + s.makeup_gain_db() - MAKEUP_REFERENCE_DBFS).abs() < 1e-4);

        let mut rig = Rig::new("FL,FR", Some((&[s], &[0, 0])));
        // RMS at the reference level.
        let a = 10f32.powf((MAKEUP_REFERENCE_DBFS + 3.0103) / 20.0);
        let out = rig.tone(1000.0, &[a; 2], 100);
        let level = db(peak(&out[0][99 * BLOCK..]));
        assert!((level - db(a)).abs() < 0.1, "{amount:?}: {level}");
    }
}

#[test]
fn meters_describe_the_level_and_the_gain_and_no_latency_is_added() {
    let s = CompressorSettings::default();
    let mut rig = Rig::new("FL,FR", Some((&[s], &[0, 0])));
    rig.tone(1000.0, &[0.5; 2], 100);
    let level = rig.meter(METER_DETECTED);
    assert!((level - rms_db(0.5)).abs() < 0.1, "{level}");
    let reduction = rig.meter(METER_COMPRESSION);
    assert!((reduction - s.curve().gain_db(rms_db(0.5))).abs() < 0.1);
    assert!((rig.meter(METER_TOTAL_GAIN) - reduction - s.makeup_gain_db()).abs() < 1e-3);
    assert_eq!(rig.control.latency(), 0);
    assert_eq!(rig.chain.latency(), 0);
}

#[test]
fn bypassed_it_leaves_the_audio_bit_identical() {
    let mut rig = Rig::new("FL,FR", None);
    let out = rig.tone(1000.0, &[0.5; 2], 4);
    rig.time = 0;
    let reference = Rig::new("FL,FR", None).tone(1000.0, &[0.5; 2], 4);
    assert_eq!(out, reference);
    assert_eq!(out[0][12], 0.5 * (TAU * 1000.0 * 12.0 / FS as f32).sin());

    // And again after it has been on and has settled.
    rig.apply(Some((&[CompressorSettings::default()], &[0, 0])));
    rig.tone(1000.0, &[0.5; 2], 20);
    rig.apply(None);
    rig.tone(1000.0, &[0.5; 2], 20);
    let time = rig.time;
    let out = rig.tone(1000.0, &[0.5; 2], 1);
    assert_eq!(
        out[0][7],
        0.5 * (TAU * 1000.0 * (time + 7) as f32 / FS as f32).sin()
    );
}

/// Every change lands on a peak of the wave, where a step would show most.
#[test]
fn changing_controls_grouping_and_bypass_does_not_click() {
    let base = CompressorSettings::default();
    let mut strong = base;
    Amount::Strong.apply(&mut strong);
    let steps: [Groups<'_>; 8] = [
        Some((&[base], &[0, 0])),
        Some((&[strong], &[0, 0])),
        Some((
            &[CompressorSettings {
                sidechain_hz: 500.0,
                ..strong
            }],
            &[0, 0],
        )),
        Some((
            &[CompressorSettings {
                detector: Detector::Peak,
                auto_makeup: false,
                makeup_db: 3.0,
                ..strong
            }],
            &[0, 0],
        )),
        Some((&[base, strong], &[0, 1])),
        None,
        Some((&[strong], &[0, 0])),
        None,
    ];
    // A period of 256 frames divides the block, and starting a quarter period
    // in puts every block's first sample, where a change lands, on a peak.
    let hz = FS as f32 / 256.0;
    let mut rig = Rig::new("FL,FR", None);
    rig.time = 64;
    let mut last = *rig.tone(hz, &[0.5; 2], 8)[0].last().unwrap();
    for step in steps {
        rig.apply(step);
        let mut heard = vec![last];
        heard.extend(&rig.tone(hz, &[0.5; 2], 48)[0]);
        last = heard[heard.len() - 1];
        // The sine's largest step at the loudest it is here.
        let slope = peak(&heard) * TAU * hz / FS as f32;
        let largest = largest_step(&heard);
        assert!(
            largest < slope * 1.05,
            "{step:?}: {largest} against {slope}"
        );
    }
}

#[test]
fn the_volume_ahead_of_the_chain_is_taken_out_of_the_level() {
    let s = CompressorSettings::default();
    let mut gains = Vec::new();
    for volume in [1.0f32, 0.125, 0.015_625] {
        let mut rig = Rig::new("FL,FR", Some((&[s], &[0, 0])));
        rig.control.set_source_volume(volume);
        rig.tone(1000.0, &[0.5 * volume; 2], 100);
        let level = rig.meter(METER_DETECTED);
        assert!((level - rms_db(0.5)).abs() < 0.1, "{volume}: {level}");
        gains.push(rig.meter(METER_TOTAL_GAIN));
    }
    assert!(
        gains.iter().all(|g| (g - gains[0]).abs() < 0.1),
        "{gains:?}"
    );
}

#[test]
fn a_muted_volume_does_not_compress_silence() {
    let mut rig = Rig::new("FL,FR", Some((&[CompressorSettings::default()], &[0, 0])));
    rig.control.set_source_volume(0.0);
    rig.tone(1000.0, &[0.0; 2], 20);
    assert_eq!(rig.meter(METER_COMPRESSION), 0.0);
}

#[test]
fn the_lfe_is_not_heard_and_groups_are_compressed_on_their_own() {
    let s = CompressorSettings {
        auto_makeup: false,
        ..CompressorSettings::default()
    };
    // Linked: a loud LFE alone moves nothing; a loud front turns it down.
    let mut rig = Rig::new("FL,FR,LFE", Some((&[s], &[0, 0, 0])));
    let out = rig.tone(1000.0, &[0.01, 0.01, 0.8], 50);
    assert!((peak(&out[2][49 * BLOCK..]) - 0.8).abs() < 1e-3);
    let out = rig.tone(1000.0, &[0.8, 0.8, 0.01], 50);
    assert!(peak(&out[2][49 * BLOCK..]) < 0.005);

    // Two groups: the quiet one keeps its level next to a loud one.
    let mut rig = Rig::new("FL,FR", Some((&[s, s], &[0, 1])));
    let out = rig.tone(1000.0, &[0.8, 0.02], 50);
    assert!(peak(&out[0][49 * BLOCK..]) < 0.3);
    assert!((peak(&out[1][49 * BLOCK..]) - 0.02).abs() < 1e-4);
}
