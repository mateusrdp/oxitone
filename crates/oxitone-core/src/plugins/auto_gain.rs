//! Auto gain: brings each channel group to a target loudness.
//!
//! The engine measures and applies; this module turns the user's settings
//! into its parameters, weighs the layout's channels and moves the audio
//! thread from one instance to the next, keeping what was measured (D101).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oxitone_dsp::auto_gain::{
    AutoGain as Engine, AutoGainLevels, AutoGainParams, SILENCE_LUFS, Weight,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::groups::Role;
use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;
use crate::meters::MeterWriter;
use crate::plugin::{
    ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings, SettingsError,
};
use crate::plugins::partition;
use crate::processor::Processor;

/// Meter slot of the input loudness, in LUFS; the silence threshold while
/// nothing audible has been measured.
pub const METER_LOUDNESS: usize = 0;
/// Meter slot of the gain applied, in dB.
pub const METER_APPLIED: usize = 1;
/// Slot set to 1 while the other two are a state a new chain can start from.
pub const METER_CARRY: usize = 2;

/// Largest boost the user can allow, in dB.
pub const MAX_BOOST_DB: f64 = 30.0;

/// How loud the output should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Quiet,
    /// Speech from a microphone.
    Voice,
    #[default]
    Normal,
    Loud,
}

impl Target {
    pub const ALL: [Target; 4] = [Target::Quiet, Target::Voice, Target::Normal, Target::Loud];

    pub fn lufs(self) -> f32 {
        match self {
            Target::Quiet => -23.0,
            Target::Voice => -20.0,
            Target::Normal => -18.0,
            Target::Loud => -14.0,
        }
    }
}

/// How fast the gain may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl Speed {
    pub const ALL: [Speed; 3] = [Speed::Slow, Speed::Normal, Speed::Fast];

    pub fn db_per_second(self) -> f32 {
        match self {
            Speed::Slow => 1.0,
            Speed::Normal => 3.0,
            Speed::Fast => 6.0,
        }
    }
}

/// What the user sets; one value per channel group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoGainSettings {
    pub target: Target,
    /// Quiet material is turned up by at most this much, in dB.
    pub max_boost_db: f64,
    pub speed: Speed,
}

impl Default for AutoGainSettings {
    fn default() -> Self {
        AutoGainSettings {
            target: Target::Normal,
            max_boost_db: 12.0,
            speed: Speed::Normal,
        }
    }
}

impl AutoGainSettings {
    /// The settings held to their ranges.
    pub fn clamped(&self) -> Self {
        AutoGainSettings {
            max_boost_db: self.max_boost_db.clamp(0.0, MAX_BOOST_DB),
            ..*self
        }
    }

    /// The engine's parameters for these settings.
    fn params(&self, enabled: bool) -> AutoGainParams {
        let s = self.clamped();
        AutoGainParams {
            enabled,
            target_lufs: s.target.lufs(),
            max_boost_db: s.max_boost_db as f32,
            rate_db_per_s: s.speed.db_per_second(),
        }
    }
}

pub struct AutoGain;

impl AutoGain {
    pub const INFO: PluginInfo = PluginInfo {
        id: "auto_gain",
        name: "Auto gain",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for AutoGain {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(AutoGainSettings::default())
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
        let settings: AutoGainSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<AutoGainSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let (sender, updates) = handover();
        let volume = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let mut control = Control {
            sample_rate,
            weights: weights(layout),
            // Until a grouping is known, one group of every channel.
            partition: vec![(0..layout.channels()).collect()],
            sender,
            volume: volume.clone(),
        };
        let mut engine = Box::new(control.build(initial));
        // A rebuilt chain would otherwise jump back to 0 dB.
        if meters.last(METER_CARRY) == 1.0 {
            engine.resume(AutoGainLevels {
                loudness_lufs: meters.last(METER_LOUDNESS),
                gain_db: meters.last(METER_APPLIED),
            });
        }
        let processor = AutoGainProcessor {
            engine,
            updates,
            volume,
            gated: 0,
            meters,
        };
        (Box::new(processor), Box::new(control))
    }
}

/// How each channel counts in BS.1770. Side speakers weigh more; in a layout
/// without side channels, the rear pair is the surround pair.
fn weights(layout: &ChannelLayout) -> Vec<Weight> {
    let roles: Vec<Role> = layout.positions().iter().map(Role::of).collect();
    let has_sides = roles.contains(&Role::Surround);
    layout
        .positions()
        .iter()
        .zip(&roles)
        .map(|(position, role)| match role {
            Role::Lfe => Weight::Excluded,
            Role::Surround => Weight::Side,
            Role::Rear if !has_sides && matches!(position.as_str(), "RL" | "RR") => Weight::Side,
            _ => Weight::Unit,
        })
        .collect()
}

struct Control {
    sample_rate: f64,
    weights: Vec<Weight>,
    /// The grouping last seen, kept for a bypass, which carries none.
    partition: Vec<Vec<usize>>,
    sender: StateSender<Engine>,
    volume: Arc<AtomicU32>,
}

impl Control {
    /// A whole new engine for `settings`; the audio thread brings it up to
    /// date from the one it has.
    fn build(&mut self, settings: ChannelSettings<'_>) -> Engine {
        let off = AutoGainSettings::default().params(false);
        let params: Vec<AutoGainParams> = match settings {
            ChannelSettings::Groups {
                groups,
                channel_group,
            } if channel_group.len() == self.weights.len() => {
                self.partition = partition(channel_group);
                self.partition
                    .iter()
                    .map(|members| {
                        groups
                            .get(channel_group[members[0]])
                            .and_then(|s| s.as_any().downcast_ref::<AutoGainSettings>())
                            .map_or(off, |s| s.params(true))
                    })
                    .collect()
            }
            _ => vec![off; self.partition.len()],
        };
        Engine::new(
            self.sample_rate,
            &self.weights,
            self.partition.iter().map(Vec::as_slice).zip(params),
        )
    }
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let engine = self.build(settings);
        self.sender.send(Box::new(engine));
    }

    fn set_source_volume(&mut self, linear: f32) {
        self.volume.store(linear.to_bits(), Ordering::Relaxed);
    }
}

/// The real-time side.
pub struct AutoGainProcessor {
    engine: Box<Engine>,
    updates: StateReceiver<Engine>,
    volume: Arc<AtomicU32>,
    /// Channels gated ahead of this block.
    gated: u64,
    meters: MeterWriter,
}

impl AutoGainProcessor {
    /// Takes the newest engine, if the last one has room to go back.
    fn adopt(&mut self) {
        if !self.updates.can_retire() {
            return;
        }
        if let Some(mut next) = self.updates.try_recv() {
            next.inherit(&mut self.engine);
            std::mem::swap(&mut self.engine, &mut next);
            self.updates.retire_with(|| Some(next));
        }
    }

    fn publish(&self, levels: AutoGainLevels, carry: bool) {
        self.meters
            .set(METER_LOUDNESS, levels.loudness_lufs.max(SILENCE_LUFS));
        self.meters.set(METER_APPLIED, levels.gain_db);
        self.meters.set(METER_CARRY, f32::from(u8::from(carry)));
    }
}

impl Processor for AutoGainProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {
        // The engine works in place and keeps no per-quantum buffers.
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        self.adopt();
        let off = AutoGainLevels {
            loudness_lufs: SILENCE_LUFS,
            gain_db: 0.0,
        };
        if self.engine.is_idle() {
            self.publish(off, false);
            return;
        }
        self.engine
            .set_volume(f32::from_bits(self.volume.load(Ordering::Relaxed)));
        self.engine.set_gated(self.gated);
        self.engine.process(buffers);
        if self.engine.is_enabled() {
            self.publish(self.engine.levels(), true);
        } else {
            self.publish(off, false);
        }
    }

    fn set_gated_channels(&mut self, channels: u64) {
        self.gated = channels;
    }
}
