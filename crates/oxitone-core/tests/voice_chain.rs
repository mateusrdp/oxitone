//! The input chain's dynamics together: auto gain holds through pauses, told
//! by the gate or by the silence threshold.

use std::f32::consts::TAU;
use std::sync::Arc;

use oxitone_core::groups::ALL;
use oxitone_core::plugins::{AutoGain, GateSettings, METER_APPLIED, NoiseGate};
use oxitone_core::{
    Chain, ChainController, ChannelLayout, Meters, PipelineKind, Profile, Registry,
};
use oxitone_dsp::noise::PinkNoise;

const FS: f64 = 48_000.0;
const BLOCK: usize = 1024;
/// Far below anything the chain reacts to.
const QUIET: f64 = -200.0;

struct Rig {
    chain: Box<Chain>,
    meters: Arc<Meters>,
    auto_gain: usize,
    noise: PinkNoise,
    time: usize,
}

impl Rig {
    /// The mono input chain with `plugins` switched on at their defaults.
    fn new(plugins: &[&str]) -> Self {
        let registry = Arc::new(Registry::builtin());
        let mut profile = Profile::flat();
        // Over the peaks of the loudest room noise used here.
        let gate = GateSettings {
            threshold_db: -30.0,
            ..GateSettings::default()
        };
        profile
            .set_group_settings(&registry, NoiseGate::INFO.id, ALL, Box::new(gate))
            .unwrap();
        for id in plugins {
            profile.set_bypassed(&registry, id, false).unwrap();
        }
        let meters = Meters::new(registry.len());
        let auto_gain = registry.index_of(AutoGain::INFO.id).unwrap();
        let mut controller =
            ChainController::new(registry, PipelineKind::Input, meters.clone(), profile);
        Rig {
            chain: controller.build(FS, BLOCK, &ChannelLayout::parse("MONO")),
            meters,
            auto_gain,
            noise: PinkNoise::new(1),
            time: 0,
        }
    }

    /// A 1 kHz tone of amplitude `tone` over pink noise of RMS `noise` dBFS.
    /// Returns the gain at the end.
    fn run(&mut self, tone: f32, noise: f64, seconds: f64) -> f32 {
        let mut data = vec![0.0f32; BLOCK];
        for _ in 0..(seconds * FS) as usize / BLOCK {
            self.noise.fill(&mut data, noise);
            for (i, s) in data.iter_mut().enumerate() {
                let t = (self.time + i) as f32 / FS as f32;
                *s += tone * (TAU * 1000.0 * t).sin();
            }
            self.time += BLOCK;
            self.chain.process(&mut [&mut data]);
        }
        self.meters.read(self.auto_gain, METER_APPLIED)
    }
}

/// -26 LUFS on one channel, so 6 dB under the voice target.
const VOICE: f32 = 0.07;

#[test]
fn a_closed_gate_holds_the_gain_over_noise_above_the_silence_threshold() {
    // Louder than silence, quieter than the gate's threshold.
    let room = -50.0;
    let pause = |plugins: &[&str]| {
        let mut rig = Rig::new(plugins);
        let settled = rig.run(VOICE, room, 8.0);
        assert!((settled - 6.0).abs() < 1.0, "{settled}");
        (rig.run(0.0, room, 8.0) - settled).abs()
    };
    let held = pause(&[NoiseGate::INFO.id, AutoGain::INFO.id]);
    assert!(held <= 0.5, "moved by {held} dB");
    // Without the gate the same noise is turned up: the test does test it.
    let pumped = pause(&[AutoGain::INFO.id]);
    assert!(pumped > 6.0, "moved by {pumped} dB");
}

#[test]
fn without_a_gate_the_silence_threshold_holds_the_gain() {
    let mut rig = Rig::new(&[AutoGain::INFO.id]);
    let settled = rig.run(VOICE, QUIET, 8.0);
    let after = rig.run(0.0, -70.0, 8.0);
    assert!((after - settled).abs() <= 0.5, "{settled} to {after}");
}

#[test]
fn the_gain_follows_again_when_the_gate_reopens() {
    let mut rig = Rig::new(&[NoiseGate::INFO.id, AutoGain::INFO.id]);
    let near = rig.run(VOICE, QUIET, 8.0);
    rig.run(0.0, QUIET, 3.0);
    // The talker moved away: 6 dB quieter, still over the gate's threshold.
    let far = rig.run(VOICE / 2.0, QUIET, 10.0);
    assert!((far - near - 6.0).abs() < 1.0, "{near} to {far}");
}
