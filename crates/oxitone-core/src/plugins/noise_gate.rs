//! The noise gate: attenuates the input while nobody speaks.
//!
//! One [`Gate`] per channel group (D79): the detector listens to the
//! group's channels (the LFE left out) and the same gain reaches all of
//! them. The decision, hysteresis, hold and range are the engine's; this
//! module turns the user's settings into its parameters, builds the gates
//! for a layout and grouping, and hands them to the audio thread (D88).

use oxitone_dsp::dynamics::{Gate, GateParams};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::groups::Role;
use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;
use crate::meters::MeterWriter;
use crate::plugin::{
    ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings, SettingsError,
};
use crate::processor::Processor;

/// Meter slot of the level the detector sees, the peak of the quantum in
/// dBFS.
pub const METER_LEVEL: usize = 0;
/// Meter slot of the gain applied, in dB (zero when open).
pub const METER_GAIN: usize = 1;

pub const MIN_THRESHOLD_DB: f64 = -80.0;
pub const MAX_THRESHOLD_DB: f64 = 0.0;
pub const MIN_HYSTERESIS_DB: f64 = 0.0;
pub const MAX_HYSTERESIS_DB: f64 = 24.0;
pub const MIN_ATTACK_MS: f64 = 0.1;
pub const MAX_ATTACK_MS: f64 = 50.0;
/// Shorter than half the period of the lowest sidechain frequency and the
/// gate would follow the wave itself (see the engine's notes).
pub const MIN_HOLD_MS: f64 = 5.0;
pub const MAX_HOLD_MS: f64 = 1000.0;
pub const MIN_RELEASE_MS: f64 = 5.0;
pub const MAX_RELEASE_MS: f64 = 2000.0;
pub const MIN_RANGE_DB: f64 = -80.0;
pub const MAX_RANGE_DB: f64 = 0.0;
pub const MIN_SIDECHAIN_HZ: f64 = 20.0;
pub const MAX_SIDECHAIN_HZ: f64 = 500.0;

/// What the user sets; one value per channel group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GateSettings {
    /// Peak level at which the gate opens, in dBFS.
    pub threshold_db: f64,
    /// How far under the threshold the level may fall before the gate
    /// starts to close.
    pub hysteresis_db: f64,
    pub attack_ms: f64,
    pub hold_ms: f64,
    pub release_ms: f64,
    /// Gain of the closed gate, in dB (zero or below). Not a mute: by
    /// default the noise is turned down, not cut, which sounds natural on
    /// a call.
    pub range_db: f64,
    /// Corner of the high-pass the detector listens through.
    pub sidechain_hz: f64,
}

impl Default for GateSettings {
    fn default() -> Self {
        GateSettings {
            threshold_db: -40.0,
            hysteresis_db: 6.0,
            attack_ms: 2.0,
            hold_ms: 100.0,
            release_ms: 150.0,
            range_db: -40.0,
            sidechain_hz: 80.0,
        }
    }
}

impl GateSettings {
    /// The settings held to their ranges.
    pub fn clamped(&self) -> Self {
        GateSettings {
            threshold_db: self.threshold_db.clamp(MIN_THRESHOLD_DB, MAX_THRESHOLD_DB),
            hysteresis_db: self
                .hysteresis_db
                .clamp(MIN_HYSTERESIS_DB, MAX_HYSTERESIS_DB),
            attack_ms: self.attack_ms.clamp(MIN_ATTACK_MS, MAX_ATTACK_MS),
            hold_ms: self.hold_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS),
            release_ms: self.release_ms.clamp(MIN_RELEASE_MS, MAX_RELEASE_MS),
            range_db: self.range_db.clamp(MIN_RANGE_DB, MAX_RANGE_DB),
            sidechain_hz: self.sidechain_hz.clamp(MIN_SIDECHAIN_HZ, MAX_SIDECHAIN_HZ),
        }
    }

    /// The level the gate closes at.
    pub fn close_threshold_db(&self) -> f64 {
        self.threshold_db - self.hysteresis_db
    }

    /// The engine's parameters for these settings.
    fn params(&self, enabled: bool) -> GateParams {
        let s = self.clamped();
        GateParams {
            enabled,
            open_db: s.threshold_db as f32,
            close_db: s.close_threshold_db() as f32,
            attack_s: (s.attack_ms / 1000.0) as f32,
            hold_s: (s.hold_ms / 1000.0) as f32,
            release_s: (s.release_ms / 1000.0) as f32,
            range_db: -s.range_db as f32,
            sidechain_hz: s.sidechain_hz as f32,
        }
    }
}

pub struct NoiseGate;

impl NoiseGate {
    pub const INFO: PluginInfo = PluginInfo {
        id: "noise_gate",
        name: "Noise gate",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for NoiseGate {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(GateSettings::default())
    }

    fn decode_settings(
        &self,
        version: u32,
        value: Value,
    ) -> Result<Box<dyn PluginSettings>, SettingsError> {
        if version > Self::INFO.settings_version {
            return Err(SettingsError::Newer {
                found: version,
                supported: Self::INFO.settings_version,
            });
        }
        let settings: GateSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<GateSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let (sender, updates) = handover();
        let mut control = Control {
            sample_rate: sample_rate as f32,
            detects: layout
                .positions()
                .iter()
                .map(|p| Role::of(p) != Role::Lfe)
                .collect(),
            // Until a grouping is known, one group of every channel.
            partition: vec![(0..layout.channels()).collect()],
            sender,
        };
        let gates = control.build(initial);
        let processor = GateProcessor {
            channels: layout.channels(),
            gates,
            updates,
            meters,
        };
        (Box::new(processor), Box::new(control))
    }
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

struct Control {
    sample_rate: f32,
    /// Per channel: whether the detector listens to it (not an LFE).
    detects: Vec<bool>,
    /// The grouping last seen, kept for a bypass, which carries none.
    partition: Vec<Vec<usize>>,
    sender: StateSender<Vec<Gate>>,
}

impl Control {
    /// The gates for `settings`: a whole new set every time, which the
    /// audio thread brings up to date from the one it has (D88).
    fn build(&mut self, settings: ChannelSettings<'_>) -> Vec<Gate> {
        let off = GateSettings::default().params(false);
        let params: Vec<GateParams> = match settings {
            ChannelSettings::Groups {
                groups,
                channel_group,
            } if channel_group.len() == self.detects.len() => {
                self.partition = partition(channel_group);
                self.partition
                    .iter()
                    .map(|members| {
                        groups
                            .get(channel_group[members[0]])
                            .and_then(|s| s.as_any().downcast_ref::<GateSettings>())
                            .map_or(off, |s| s.params(true))
                    })
                    .collect()
            }
            // Bypassed, or a grouping that does not fit the layout: the
            // gate lets everything through, in the grouping it had.
            _ => vec![off; self.partition.len()],
        };
        let channels = self.detects.len();
        self.partition
            .iter()
            .zip(params)
            .map(|(members, params)| {
                let detect: Vec<usize> = members
                    .iter()
                    .copied()
                    .filter(|&c| self.detects[c])
                    .collect();
                Gate::new(self.sample_rate, channels, members, &detect, params)
            })
            .collect()
    }
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let gates = self.build(settings);
        self.sender.send(Box::new(gates));
    }
}

/// The real-time side.
pub struct GateProcessor {
    channels: usize,
    gates: Vec<Gate>,
    updates: StateReceiver<Vec<Gate>>,
    meters: MeterWriter,
}

impl GateProcessor {
    /// Takes the newest set of gates, if the last one has room to go back.
    /// The new gates carry on from the old ones, which return to the
    /// control side to be freed.
    fn adopt(&mut self) {
        if !self.updates.can_retire() {
            return;
        }
        let Some(mut next) = self.updates.try_recv() else {
            return;
        };
        for gate in next.iter_mut() {
            gate.inherit(&self.gates);
        }
        std::mem::swap(&mut self.gates, &mut *next);
        self.updates.retire_with(|| Some(next));
    }
}

impl Processor for GateProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {
        // The gates work in blocks of their own and keep their scratch.
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        debug_assert_eq!(buffers.len(), self.channels);
        if buffers.len() != self.channels {
            return;
        }
        self.adopt();
        let (mut level, mut gain) = (f32::MIN, 0.0f32);
        for gate in &mut self.gates {
            gate.process(buffers);
            level = level.max(gate.level_db());
            gain = gain.min(gate.gain_db());
        }
        self.meters.set(METER_LEVEL, level);
        self.meters.set(METER_GAIN, gain);
    }
}
