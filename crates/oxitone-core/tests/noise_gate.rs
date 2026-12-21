//! The noise gate through the plugin interface: settings, what it does to
//! a chain of channel groups, and whether it clicks.

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::plugins::{GateSettings, METER_GAIN, METER_LEVEL, NoiseGate};
use oxitone_core::{
    Chain, ChannelLayout, ChannelSettings, Meters, Plugin, PluginControl, PluginSettings,
};
use serde_json::json;

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;

/// The gate in a chain, with its control, meters and per-channel group map.
struct Rig {
    chain: Chain,
    control: Box<dyn PluginControl>,
    meters: Arc<Meters>,
}

/// Settings for one group per entry of `groups`, channel `c` in group
/// `channel_group[c]`; `None` is bypass.
fn with<R>(
    groups: Option<(&[GateSettings], &[usize])>,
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
    fn new(layout: &str, groups: Option<(&[GateSettings], &[usize])>) -> Rig {
        let layout = ChannelLayout::parse(layout);
        let meters = Meters::new(1);
        let (processor, control) = with(groups, |initial| {
            NoiseGate.instantiate(FS, &layout, initial, meters.writer(0))
        });
        Rig {
            chain: Chain::new(FS, BLOCK, layout, vec![processor]),
            control,
            meters,
        }
    }

    fn set(&mut self, groups: Option<(&[GateSettings], &[usize])>) {
        with(groups, |s| self.control.apply(s));
    }

    /// Processes `data` in place in blocks of [`BLOCK`].
    fn run(&mut self, data: &mut [Vec<f32>]) {
        let frames = data[0].len();
        for start in (0..frames).step_by(BLOCK) {
            let end = (start + BLOCK).min(frames);
            let mut slices: Vec<&mut [f32]> = data.iter_mut().map(|d| &mut d[start..end]).collect();
            self.chain.process(&mut slices);
        }
    }

    fn gain(&self) -> f32 {
        self.meters.read(0, METER_GAIN)
    }

    fn level(&self) -> f32 {
        self.meters.read(0, METER_LEVEL)
    }
}

fn tone(level_db: f32, seconds: f32) -> Vec<f32> {
    let amplitude = 10f32.powf(level_db / 20.0);
    (0..(seconds * FS as f32) as usize)
        .map(|n| amplitude * (TAU * 1013.0 * n as f32 / FS as f32).sin())
        .collect()
}

fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * FS as f32) as usize]
}

const DEFAULT: GateSettings = GateSettings {
    threshold_db: -40.0,
    hysteresis_db: 6.0,
    attack_ms: 2.0,
    hold_ms: 100.0,
    release_ms: 150.0,
    range_db: -40.0,
    sidechain_hz: 80.0,
};

#[test]
fn it_is_off_until_a_profile_turns_it_on_and_the_defaults_are_a_soft_gate() {
    const { assert!(NoiseGate::INFO.bypassed_by_default) };
    let d = GateSettings::default();
    assert_eq!(d, DEFAULT);
    assert_eq!(d.range_db, -40.0, "a range, not a mute");
    assert!(d.close_threshold_db() < d.threshold_db);
}

#[test]
fn settings_round_trip_and_are_held_to_their_ranges_on_load() {
    let s = GateSettings {
        threshold_db: -33.5,
        hold_ms: 250.0,
        ..DEFAULT
    };
    let json = s.to_json().unwrap();
    let back = NoiseGate.decode_settings(1, json).unwrap();
    assert_eq!(back.as_any().downcast_ref::<GateSettings>(), Some(&s));

    let wild = NoiseGate
        .decode_settings(
            1,
            json!({"threshold_db": 12.0, "hold_ms": 0.0, "range_db": 9.0, "sidechain_hz": 5.0}),
        )
        .unwrap();
    let w = wild.as_any().downcast_ref::<GateSettings>().unwrap();
    assert_eq!(
        (w.threshold_db, w.hold_ms, w.range_db, w.sidechain_hz),
        (0.0, 5.0, 0.0, 20.0)
    );
    // Missing fields take their defaults.
    assert_eq!(w.release_ms, DEFAULT.release_ms);
    assert!(NoiseGate.decode_settings(2, json!({})).is_err());
}

#[test]
fn it_closes_on_silence_and_opens_on_speech_and_the_meters_follow() {
    let mut rig = Rig::new("FL,FR", Some((&[DEFAULT], &[0, 0])));
    let mut quiet = vec![silence(2.0); 2];
    rig.run(&mut quiet);
    assert!((rig.gain() + 40.0).abs() < 0.01, "gain {}", rig.gain());

    let mut speech = vec![tone(-12.0, 0.5); 2];
    rig.run(&mut speech);
    assert_eq!(rig.gain(), 0.0);
    assert!((rig.level() + 12.0).abs() < 0.2, "level {}", rig.level());
}

#[test]
fn bypassed_it_is_bit_exact_and_enabling_it_does_not_cut_the_first_word() {
    let mut rig = Rig::new("FL,FR", None);
    let input = tone(-60.0, 0.5);
    let mut data = vec![input.clone(); 2];
    rig.run(&mut data);
    assert_eq!(data[0], input);
    assert_eq!(data[1], input);

    // Switched on, it starts open: a word that begins at once passes.
    rig.set(Some((&[DEFAULT], &[0, 0])));
    let word = tone(-12.0, 0.2);
    let mut data = vec![word.clone(); 2];
    rig.run(&mut data);
    assert_eq!(data[0], word);
}

#[test]
fn bypassing_a_closed_gate_and_moving_every_control_do_not_click() {
    let slope = |level_db: f32| 10f32.powf(level_db / 20.0) * TAU * 1013.0 / FS as f32;
    let largest_step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };

    // A closed gate, bypassed: the signal comes back over the attack.
    let mut rig = Rig::new("FL", Some((&[DEFAULT], &[0])));
    rig.run(&mut [silence(2.0)]);
    rig.set(None);
    let mut data = [tone(-10.0, 0.2)];
    rig.run(&mut data);
    assert!(largest_step(&data[0]) < 1.15 * slope(-10.0));

    // Every control moved while a tone plays and the gate is open.
    let mut rig = Rig::new("FL", Some((&[DEFAULT], &[0])));
    let mut warm = [tone(-10.0, 0.3)];
    rig.run(&mut warm);
    let moved = GateSettings {
        threshold_db: -60.0,
        hysteresis_db: 12.0,
        attack_ms: 20.0,
        hold_ms: 500.0,
        release_ms: 1000.0,
        range_db: -20.0,
        sidechain_hz: 300.0,
    };
    rig.set(Some((&[moved], &[0])));
    let mut data = [tone(-10.0, 0.3)];
    rig.run(&mut data);
    // The sidechain moved with the gate open, so the tone is untouched.
    assert!(largest_step(&data[0]) < 1.01 * slope(-10.0));
}

#[test]
fn settings_changed_while_the_gate_works_keep_its_state() {
    let mut rig = Rig::new("FL", Some((&[DEFAULT], &[0])));
    rig.run(&mut [silence(2.0)]);
    assert!((rig.gain() + 40.0).abs() < 0.01);
    // Raising the range or moving the threshold must not reopen it.
    rig.set(Some((
        &[GateSettings {
            threshold_db: -30.0,
            range_db: -60.0,
            ..DEFAULT
        }],
        &[0],
    )));
    rig.run(&mut [silence(2.0)]);
    assert!((rig.gain() + 60.0).abs() < 0.01, "gain {}", rig.gain());
}

#[test]
fn a_group_opens_as_one_and_the_lfe_stays_out_of_detection() {
    let layout = "FL,FR,FC,LFE,RL,RR";
    let all = [0; 6];
    let mut rig = Rig::new(layout, Some((&[DEFAULT], &all)));
    let mut data: Vec<Vec<f32>> = (0..6)
        .map(|c| {
            if c == 3 {
                tone(-10.0, 2.0)
            } else {
                silence(2.0)
            }
        })
        .collect();
    rig.run(&mut data);
    assert!((rig.gain() + 40.0).abs() < 0.01, "the LFE opened the gate");

    // A loud rear channel opens it for every channel, the LFE included.
    let mut data: Vec<Vec<f32>> = (0..6)
        .map(|c| {
            if c == 4 || c == 3 {
                tone(-10.0, 2.0)
            } else {
                silence(2.0)
            }
        })
        .collect();
    let lfe = data[3].clone();
    rig.run(&mut data);
    assert_eq!(rig.gain(), 0.0);
    let n = lfe.len() - 1;
    assert_eq!(data[3][n], lfe[n]);
}

#[test]
fn split_groups_gate_each_channel_alone_and_regrouping_keeps_the_gain() {
    let mut rig = Rig::new("FL,FR", Some((&[DEFAULT, DEFAULT], &[0, 1])));
    let mut data = vec![tone(-10.0, 2.0), silence(2.0)];
    rig.run(&mut data);
    // The left channel passes, the right is shut.
    let n = data[0].len() - 1;
    assert_eq!(data[0][n], tone(-10.0, 2.0)[n]);
    // The meter shows the gain of the most closed group.
    assert!((rig.gain() + 40.0).abs() < 0.01);

    // Linking them: the shut right channel was at −40 dB; the new group
    // starts from the gain of its first channel (open), so a sound on the
    // right channel is not cut, and the left does not jump.
    rig.set(Some((&[DEFAULT], &[0, 0])));
    let mut data = vec![tone(-10.0, 0.1), silence(0.1)];
    let before = data[0].clone();
    rig.run(&mut data);
    assert_eq!(data[0], before);
}

#[test]
fn it_reports_no_latency() {
    let rig = Rig::new("FL,FR", Some((&[DEFAULT], &[0, 0])));
    assert_eq!(rig.chain.latency(), 0);
}
