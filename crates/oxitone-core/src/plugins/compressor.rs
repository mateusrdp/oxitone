//! The compressor: turns down what is loud and, with make-up gain, brings the
//! rest up.
//!
//! One [`Dynamics`] stage per channel group, with the LFE left out of
//! detection. This module turns the user's settings into its parameters and
//! hands new stages to the audio thread, which carry on from the old ones
//! (D106). It runs after auto gain, so the thresholds meet material at a known
//! loudness (D105).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oxitone_dsp::dynamics::fastmath::power_to_db;
use oxitone_dsp::dynamics::{Curve, CurveKind, DetectorMode, Dynamics, DynamicsParams};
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

/// Meter slot of the highest level the detector saw in the quantum, in dBFS
/// with OxiTone's volume taken out.
pub const METER_DETECTED: usize = 0;
/// Meter slot of the largest gain reduction of the quantum, in dB.
pub const METER_COMPRESSION: usize = 1;
/// Meter slot of that reduction with the make-up gain, in dB.
pub const METER_TOTAL_GAIN: usize = 2;

pub const MIN_COMPRESSOR_THRESHOLD_DB: f64 = -60.0;
pub const MAX_COMPRESSOR_THRESHOLD_DB: f64 = 0.0;
pub const MIN_RATIO: f64 = 1.0;
pub const MAX_RATIO: f64 = 20.0;
pub const MIN_KNEE_DB: f64 = 0.0;
pub const MAX_KNEE_DB: f64 = 24.0;
pub const MIN_COMPRESSOR_ATTACK_MS: f64 = 0.1;
pub const MAX_COMPRESSOR_ATTACK_MS: f64 = 200.0;
pub const MIN_COMPRESSOR_RELEASE_MS: f64 = 10.0;
pub const MAX_COMPRESSOR_RELEASE_MS: f64 = 2000.0;
pub const MIN_COMPRESSOR_SIDECHAIN_HZ: f64 = 20.0;
pub const MAX_COMPRESSOR_SIDECHAIN_HZ: f64 = 500.0;
pub const MAX_MAKEUP_DB: f64 = 24.0;

/// Level automatic make-up gain leaves unchanged, in dBFS.
pub const MAKEUP_REFERENCE_DBFS: f32 = -18.0;

/// Averaging window of the RMS detector.
const RMS_WINDOW_S: f32 = 0.01;
/// Reduction and make-up leave at one rate on bypass, so their difference
/// does not show as a dip.
const BYPASS_S: f32 = 0.005;
/// Smallest volume taken out of the level, so a muted sink does not put
/// silence over the threshold.
const MIN_VOLUME: f32 = 1e-3;

/// What the detector measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Detector {
    /// Follows loudness.
    #[default]
    Rms,
    /// Follows single peaks.
    Peak,
}

impl Detector {
    pub const ALL: [Detector; 2] = [Detector::Rms, Detector::Peak];
}

/// The main control: a threshold, ratio and knee together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Amount {
    Light,
    Medium,
    Strong,
}

impl Amount {
    pub const ALL: [Amount; 3] = [Amount::Light, Amount::Medium, Amount::Strong];

    /// Threshold in dB, ratio and knee in dB.
    fn curve(self) -> (f64, f64, f64) {
        match self {
            Amount::Light => (-20.0, 2.0, 8.0),
            Amount::Medium => (-26.0, 3.0, 8.0),
            Amount::Strong => (-32.0, 5.0, 10.0),
        }
    }

    /// Sets the curve of `settings`, leaving the rest.
    pub fn apply(self, settings: &mut CompressorSettings) {
        (settings.threshold_db, settings.ratio, settings.knee_db) = self.curve();
    }

    /// The amount whose curve `settings` has, if any.
    pub fn of(settings: &CompressorSettings) -> Option<Amount> {
        let curve = (settings.threshold_db, settings.ratio, settings.knee_db);
        Amount::ALL.into_iter().find(|a| a.curve() == curve)
    }
}

/// What the user sets; one value per channel group. The default is
/// [`Amount::Medium`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorSettings {
    /// Level above which the gain falls, in dBFS.
    pub threshold_db: f64,
    pub ratio: f64,
    pub knee_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// Corner of the high-pass the detector listens through, so bass does
    /// not pump the level.
    pub sidechain_hz: f64,
    pub detector: Detector,
    /// Make-up gain from the curve, in place of `makeup_db`.
    pub auto_makeup: bool,
    pub makeup_db: f64,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        let (threshold_db, ratio, knee_db) = Amount::Medium.curve();
        CompressorSettings {
            threshold_db,
            ratio,
            knee_db,
            attack_ms: 10.0,
            release_ms: 200.0,
            sidechain_hz: 80.0,
            detector: Detector::Rms,
            auto_makeup: true,
            makeup_db: 0.0,
        }
    }
}

impl CompressorSettings {
    /// The settings held to their ranges.
    pub fn clamped(&self) -> Self {
        CompressorSettings {
            threshold_db: self
                .threshold_db
                .clamp(MIN_COMPRESSOR_THRESHOLD_DB, MAX_COMPRESSOR_THRESHOLD_DB),
            ratio: self.ratio.clamp(MIN_RATIO, MAX_RATIO),
            knee_db: self.knee_db.clamp(MIN_KNEE_DB, MAX_KNEE_DB),
            attack_ms: self
                .attack_ms
                .clamp(MIN_COMPRESSOR_ATTACK_MS, MAX_COMPRESSOR_ATTACK_MS),
            release_ms: self
                .release_ms
                .clamp(MIN_COMPRESSOR_RELEASE_MS, MAX_COMPRESSOR_RELEASE_MS),
            sidechain_hz: self
                .sidechain_hz
                .clamp(MIN_COMPRESSOR_SIDECHAIN_HZ, MAX_COMPRESSOR_SIDECHAIN_HZ),
            makeup_db: self.makeup_db.clamp(0.0, MAX_MAKEUP_DB),
            ..*self
        }
    }

    /// The static curve these settings describe.
    pub fn curve(&self) -> Curve {
        let s = self.clamped();
        Curve {
            kind: CurveKind::Compress,
            threshold_db: s.threshold_db as f32,
            ratio: s.ratio as f32,
            knee_db: s.knee_db as f32,
            range_db: Curve::UNITY.range_db,
        }
    }

    /// The make-up gain in effect, in dB.
    pub fn makeup_gain_db(&self) -> f32 {
        if self.auto_makeup {
            // Not −0.0, which a view would print with its sign.
            0.0 - self.curve().gain_db(MAKEUP_REFERENCE_DBFS)
        } else {
            self.clamped().makeup_db as f32
        }
    }

    /// The engine's parameters for these settings.
    fn params(&self) -> DynamicsParams {
        let s = self.clamped();
        DynamicsParams {
            detector: match s.detector {
                Detector::Rms => DetectorMode::Rms,
                Detector::Peak => DetectorMode::Peak,
            },
            rms_window_s: RMS_WINDOW_S,
            sidechain_hz: Some(s.sidechain_hz as f32),
            curve: s.curve(),
            attack_s: (s.attack_ms / 1000.0) as f32,
            release_s: (s.release_ms / 1000.0) as f32,
            lookahead: 0,
            makeup_db: s.makeup_gain_db(),
        }
    }
}

/// A bypassed group: the gain goes to 0 dB and the stage then sleeps.
const OFF: DynamicsParams = DynamicsParams {
    attack_s: BYPASS_S,
    release_s: BYPASS_S,
    ..DynamicsParams::UNITY
};

pub struct Compressor;

impl Compressor {
    pub const INFO: PluginInfo = PluginInfo {
        id: "compressor",
        name: "Compressor",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for Compressor {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(CompressorSettings::default())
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
        let settings: CompressorSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<CompressorSettings>()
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
            sample_rate: sample_rate as f32,
            detects: layout
                .positions()
                .iter()
                .map(|p| Role::of(p) != Role::Lfe)
                .collect(),
            // Until a grouping is known, one group of every channel.
            partition: vec![(0..layout.channels()).collect()],
            sender,
            volume: volume.clone(),
        };
        let processor = CompressorProcessor {
            groups: control.build(initial),
            updates,
            volume,
            meters,
        };
        (Box::new(processor), Box::new(control))
    }
}

struct Control {
    sample_rate: f32,
    /// Per channel: whether the detector listens to it (not an LFE).
    detects: Vec<bool>,
    /// The grouping last seen, kept for a bypass, which carries none.
    partition: Vec<Vec<usize>>,
    sender: StateSender<Vec<Dynamics>>,
    volume: Arc<AtomicU32>,
}

impl Control {
    /// A whole new set of stages for `settings`; the audio thread brings it
    /// up to date from the one it has.
    fn build(&mut self, settings: ChannelSettings<'_>) -> Vec<Dynamics> {
        let params: Vec<DynamicsParams> = match settings {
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
                            .and_then(|s| s.as_any().downcast_ref::<CompressorSettings>())
                            .map_or(OFF, CompressorSettings::params)
                    })
                    .collect()
            }
            _ => vec![OFF; self.partition.len()],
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
                Dynamics::for_group(self.sample_rate, channels, members, &detect, 0, params)
            })
            .collect()
    }
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let groups = self.build(settings);
        self.sender.send(Box::new(groups));
    }

    fn set_source_volume(&mut self, linear: f32) {
        self.volume.store(linear.to_bits(), Ordering::Relaxed);
    }
}

/// The real-time side.
pub struct CompressorProcessor {
    groups: Vec<Dynamics>,
    updates: StateReceiver<Vec<Dynamics>>,
    volume: Arc<AtomicU32>,
    meters: MeterWriter,
}

impl CompressorProcessor {
    /// Takes the newest stages, if the last ones have room to go back.
    fn adopt(&mut self) {
        if !self.updates.can_retire() {
            return;
        }
        let Some(mut next) = self.updates.try_recv() else {
            return;
        };
        for group in next.iter_mut() {
            group.inherit(&self.groups);
        }
        std::mem::swap(&mut self.groups, &mut *next);
        self.updates.retire_with(|| Some(next));
    }
}

impl Processor for CompressorProcessor {
    fn prepare(&mut self, _sample_rate: f64, _max_frames: usize, _layout: &ChannelLayout) {
        // The stages work in blocks of their own and keep their scratch.
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        self.adopt();
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed)).max(MIN_VOLUME);
        // The volume ahead of the chain is not part of the material (D104).
        let reference_db = power_to_db(volume * volume);
        for group in &mut self.groups {
            group.set_reference_db(reference_db);
            group.process(buffers);
        }
        // The first group's, so that level and gain describe one point.
        if let Some(levels) = self.groups.first().map(Dynamics::levels) {
            self.meters.set(METER_DETECTED, levels.level_db);
            self.meters.set(METER_COMPRESSION, levels.reduction_db);
            self.meters.set(METER_TOTAL_GAIN, levels.gain_db);
        }
    }
}
