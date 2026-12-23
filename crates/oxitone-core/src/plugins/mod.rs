//! Built-in plugins. Adding one means implementing it in its own module,
//! registering it in [`register_builtin`] and placing it in each pipeline
//! that runs it, at its default position.

mod auto_gain;
mod bass_enhancer;
mod compressor;
mod graphic_eq;
#[cfg(any(test, feature = "test-plugins"))]
pub mod latency_probe;
mod limiter;
mod noise_gate;
mod noise_reduction;
mod parametric_eq;

pub use auto_gain::{
    AutoGain, AutoGainProcessor, AutoGainSettings, MAX_BOOST_DB, METER_APPLIED, METER_CARRY,
    METER_LOUDNESS, Speed, Target,
};
pub use bass_enhancer::{
    BassEnhancer, BassProcessor, METER_BAND, METER_HARMONICS, REFERENCE_DBFS, compensation,
};
pub use compressor::{
    Amount, Compressor, CompressorProcessor, CompressorSettings, Detector, MAKEUP_REFERENCE_DBFS,
    MAX_COMPRESSOR_ATTACK_MS, MAX_COMPRESSOR_RELEASE_MS, MAX_COMPRESSOR_SIDECHAIN_HZ,
    MAX_COMPRESSOR_THRESHOLD_DB, MAX_KNEE_DB, MAX_MAKEUP_DB, MAX_RATIO, METER_COMPRESSION,
    METER_DETECTED, METER_TOTAL_GAIN, MIN_COMPRESSOR_ATTACK_MS, MIN_COMPRESSOR_RELEASE_MS,
    MIN_COMPRESSOR_SIDECHAIN_HZ, MIN_COMPRESSOR_THRESHOLD_DB, MIN_KNEE_DB, MIN_RATIO,
};
pub use graphic_eq::GraphicEq;
#[cfg(any(test, feature = "test-plugins"))]
pub use latency_probe::{LatencyProbe, LatencyProbeSettings};
pub use limiter::{
    Limiter, LimiterProcessor, LimiterSettings, Lookahead, MAX_CEILING_DB, MAX_LIMITER_RELEASE_MS,
    METER_INPUT, METER_OUTPUT, METER_REDUCTION, MIN_CEILING_DB, MIN_LIMITER_RELEASE_MS,
};
pub use noise_gate::{
    GateProcessor, GateSettings, MAX_ATTACK_MS, MAX_HOLD_MS, MAX_HYSTERESIS_DB, MAX_RANGE_DB,
    MAX_RELEASE_MS, MAX_SIDECHAIN_HZ, MAX_THRESHOLD_DB, METER_GAIN, METER_LEVEL, MIN_ATTACK_MS,
    MIN_HOLD_MS, MIN_HYSTERESIS_DB, MIN_RANGE_DB, MIN_RELEASE_MS, MIN_SIDECHAIN_HZ,
    MIN_THRESHOLD_DB, NoiseGate,
};
pub use noise_reduction::{
    METER_VOICE, NoiseReduction, NoiseReductionProcessor, NoiseReductionSettings,
};
pub use parametric_eq::ParametricEq;

use crate::groups::Role;
use crate::layout::ChannelLayout;
use crate::plugin::{Biquad, BiquadPlugin, ChannelSettings, Registry};
use crate::store::PipelineKind;

pub fn register_builtin(registry: &mut Registry) {
    registry.register(Biquad::<GraphicEq>::new());
    registry.register(Biquad::<ParametricEq>::new());
    registry.register(BassEnhancer);
    registry.register(NoiseGate);
    registry.register(AutoGain);
    registry.register(Compressor);
    registry.register(Limiter);
    registry.register(NoiseReduction);
    // Default chain order per pipeline. The input chain starts with noise
    // reduction and the gate, so that what comes after never amplifies room
    // noise, and the gate's threshold meets the denoised level.
    registry.place(PipelineKind::Input, NoiseReduction::INFO.id);
    registry.place(PipelineKind::Input, NoiseGate::INFO.id);
    for kind in PipelineKind::ALL {
        registry.place(kind, GraphicEq::INFO.id);
        registry.place(kind, ParametricEq::INFO.id);
    }
    // A talker is brought to one loudness, then evened out, then held under
    // the ceiling.
    registry.place(PipelineKind::Input, AutoGain::INFO.id);
    registry.place(PipelineKind::Input, Compressor::INFO.id);
    registry.place(PipelineKind::Input, Limiter::INFO.id);
    set_voice_defaults(registry);
    // Made for speakers; a microphone has no use for it.
    registry.place(PipelineKind::Output, BassEnhancer::INFO.id);
    // After what changes the level, so that it corrects for it.
    registry.place(PipelineKind::Output, AutoGain::INFO.id);
    // After auto gain, so that its thresholds meet a known loudness (D105).
    registry.place(PipelineKind::Output, Compressor::INFO.id);
    // Last, so that nothing after it can raise a peak past its ceiling.
    registry.place(PipelineKind::Output, Limiter::INFO.id);
}

/// What the input pipeline starts the dynamics plugins from. The limiter's
/// own defaults already suit a voice.
fn set_voice_defaults(registry: &mut Registry) {
    registry.set_default_settings(
        PipelineKind::Input,
        AutoGain::INFO.id,
        AutoGainSettings {
            target: Target::Voice,
            // A talker far from the microphone, around -40 dBFS, needs 20 dB.
            max_boost_db: 24.0,
            speed: Speed::Fast,
        },
    );
    registry.set_default_settings(
        PipelineKind::Input,
        Compressor::INFO.id,
        CompressorSettings {
            // Above the fundamentals' plosives and desk thumps.
            sidechain_hz: 100.0,
            ..CompressorSettings::default()
        },
    );
}

/// The grouping of the plugins that run one stage per channel group, on the
/// control side.
struct Grouped {
    channels: usize,
    /// The channels of each group. Kept for a bypass, which carries none.
    partition: Vec<Vec<usize>>,
}

impl Grouped {
    /// Until a grouping is known, one group of every channel.
    fn new(channels: usize) -> Self {
        Grouped {
            channels,
            partition: vec![(0..channels).collect()],
        }
    }

    /// Each group's channels with its parameters. When bypassed, or if the
    /// grouping does not fit the layout, every group gets `off`, in the
    /// grouping it had.
    fn params<S: 'static, T: Copy>(
        &mut self,
        settings: ChannelSettings<'_>,
        off: T,
        params: impl Fn(&S) -> T,
    ) -> Vec<(&[usize], T)> {
        let each: Vec<T> = match settings {
            ChannelSettings::Groups {
                groups,
                channel_group,
            } if channel_group.len() == self.channels => {
                self.partition = partition(channel_group);
                self.partition
                    .iter()
                    .map(|members| {
                        groups
                            .get(channel_group[members[0]])
                            .and_then(|s| s.as_any().downcast_ref::<S>())
                            .map_or(off, &params)
                    })
                    .collect()
            }
            _ => vec![off; self.partition.len()],
        };
        self.partition.iter().map(Vec::as_slice).zip(each).collect()
    }
}

/// Per channel: whether a detector listens to it (not to an LFE).
fn detected(layout: &ChannelLayout) -> Vec<bool> {
    layout
        .positions()
        .iter()
        .map(|p| Role::of(p) != Role::Lfe)
        .collect()
}

/// Those of `members` that are in `detects`.
fn listening(members: &[usize], detects: &[bool]) -> Vec<usize> {
    members.iter().copied().filter(|&c| detects[c]).collect()
}

/// The channels of each group, groups in order of their first channel.
fn partition(channel_group: &[usize]) -> Vec<Vec<usize>> {
    let mut ids: Vec<usize> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (channel, id) in channel_group.iter().enumerate() {
        match ids.iter().position(|i| i == id) {
            Some(g) => groups[g].push(channel),
            None => {
                ids.push(*id);
                groups.push(vec![channel]);
            }
        }
    }
    groups
}

/// Registers the plugins that exist only to test the host (a delay that
/// reports its latency) and places them last in both pipelines.
#[cfg(any(test, feature = "test-plugins"))]
pub fn register_test_plugins(registry: &mut Registry) {
    registry.register(LatencyProbe);
    for kind in PipelineKind::ALL {
        registry.place(kind, LatencyProbe::INFO.id);
    }
}
