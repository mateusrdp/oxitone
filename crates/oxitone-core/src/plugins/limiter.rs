//! The limiter: a brickwall at the end of the output chain.
//!
//! One gain per channel group, with an LFE limited by a gain of its own
//! (D93). The engine does the limiting; this module turns the user's settings
//! into its parameters and moves the audio thread from one limiter to the
//! next without a click, also when the latency differs (D94).

use oxitone_dsp::dynamics::{Limiter as Engine, LimiterLevels, LimiterParams};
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
use crate::slices::SliceTable;

/// Meter slot of the input peak the detectors saw, in dBFS.
pub const METER_INPUT: usize = 0;
/// Meter slot of the largest gain reduction of the quantum, in dB.
pub const METER_REDUCTION: usize = 1;
/// Meter slot of the output peak, in dBFS.
pub const METER_OUTPUT: usize = 2;

pub const MIN_CEILING_DB: f64 = -24.0;
pub const MAX_CEILING_DB: f64 = 0.0;
pub const MIN_LIMITER_RELEASE_MS: f64 = 10.0;
pub const MAX_LIMITER_RELEASE_MS: f64 = 1000.0;

/// Crossfade from the replaced limiter to the new one.
const FADE_SECONDS: f64 = 0.01;

/// How far ahead the limiter looks, which is the latency it adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum Lookahead {
    #[serde(rename = "off")]
    Off,
    #[default]
    #[serde(rename = "2ms")]
    Ms2,
    #[serde(rename = "5ms")]
    Ms5,
}

impl Lookahead {
    pub const ALL: [Lookahead; 3] = [Lookahead::Off, Lookahead::Ms2, Lookahead::Ms5];

    pub fn millis(self) -> u32 {
        match self {
            Lookahead::Off => 0,
            Lookahead::Ms2 => 2,
            Lookahead::Ms5 => 5,
        }
    }

    fn frames(self, sample_rate: f64) -> usize {
        ((f64::from(self.millis()) * sample_rate / 1000.0).round() as usize)
            .min(Engine::MAX_LOOKAHEAD)
    }
}

/// What the user sets; one value per channel group, except the lookahead,
/// which is one for the whole plugin (the longest of the groups').
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimiterSettings {
    /// No output sample exceeds this level, in dBFS.
    pub ceiling_db: f64,
    pub release_ms: f64,
    /// Release that adapts to how dense the peaks are, in place of
    /// `release_ms`.
    pub auto_release: bool,
    pub lookahead: Lookahead,
    /// Hold the signal between the samples under the ceiling too.
    pub true_peak: bool,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        LimiterSettings {
            ceiling_db: -1.0,
            release_ms: 100.0,
            auto_release: false,
            lookahead: Lookahead::Ms2,
            true_peak: false,
        }
    }
}

impl LimiterSettings {
    /// The settings held to their ranges.
    pub fn clamped(&self) -> Self {
        LimiterSettings {
            ceiling_db: self.ceiling_db.clamp(MIN_CEILING_DB, MAX_CEILING_DB),
            release_ms: self
                .release_ms
                .clamp(MIN_LIMITER_RELEASE_MS, MAX_LIMITER_RELEASE_MS),
            ..*self
        }
    }

    /// The engine's parameters for these settings.
    fn params(&self) -> LimiterParams {
        let s = self.clamped();
        LimiterParams {
            ceiling_db: s.ceiling_db as f32,
            release_s: (s.release_ms / 1000.0) as f32,
            auto_release: s.auto_release,
            true_peak: s.true_peak,
        }
    }
}

pub struct Limiter;

impl Limiter {
    pub const INFO: PluginInfo = PluginInfo {
        id: "limiter",
        name: "Limiter",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for Limiter {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(LimiterSettings::default())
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
        let settings: LimiterSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<LimiterSettings>()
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
            sample_rate,
            lfe: layout
                .positions()
                .iter()
                .map(|p| Role::of(p) == Role::Lfe)
                .collect(),
            latency: 0,
            sender,
        };
        let processor = LimiterProcessor {
            current: Box::new(control.build(initial)),
            next: None,
            updates,
            meters,
            fade: ((sample_rate * FADE_SECONDS) as usize).max(1),
            scratch: Vec::new(),
            slices: SliceTable::with_capacity(layout.channels()),
        };
        (Box::new(processor), Box::new(control))
    }
}

struct Control {
    sample_rate: f64,
    /// Per channel: whether it is an LFE.
    lfe: Vec<bool>,
    /// Latency of the limiter last built.
    latency: usize,
    sender: StateSender<Engine>,
}

impl Control {
    /// A whole new limiter for `settings`; one without groups when bypassed,
    /// which does nothing and adds no latency.
    fn build(&mut self, settings: ChannelSettings<'_>) -> Engine {
        let mut lookahead = Lookahead::Off;
        let mut groups: Vec<(Vec<usize>, LimiterParams)> = Vec::new();
        if let ChannelSettings::Groups {
            groups: settings,
            channel_group,
        } = settings
        {
            for (index, group) in settings.iter().enumerate() {
                let Some(s) = group.as_any().downcast_ref::<LimiterSettings>() else {
                    continue;
                };
                lookahead = lookahead.max(s.lookahead);
                for lfe in [false, true] {
                    let members: Vec<usize> = channel_group
                        .iter()
                        .enumerate()
                        .filter(|&(c, &g)| g == index && self.lfe.get(c) == Some(&lfe))
                        .map(|(c, _)| c)
                        .collect();
                    if !members.is_empty() {
                        groups.push((members, s.params()));
                    }
                }
            }
        }
        let engine = Engine::new(
            self.sample_rate as f32,
            self.lfe.len(),
            lookahead.frames(self.sample_rate),
            groups.iter().map(|(m, p)| (m.as_slice(), *p)),
        );
        self.latency = engine.latency();
        engine
    }
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let engine = self.build(settings);
        self.sender.send(Box::new(engine));
    }

    fn latency(&self) -> usize {
        self.latency
    }
}

/// The real-time side.
pub struct LimiterProcessor {
    current: Box<Engine>,
    /// The limiter taking over, and the frames it has run.
    next: Option<(Box<Engine>, usize)>,
    updates: StateReceiver<Engine>,
    meters: MeterWriter,
    /// Length of the crossfade in frames.
    fade: usize,
    /// The new limiter's copy of the input, one buffer per channel.
    scratch: Vec<Vec<f32>>,
    slices: SliceTable,
}

impl LimiterProcessor {
    /// Starts on the newest limiter, if the last change is done and the one
    /// it replaces will have room to go back. It carries on the release of
    /// the current one.
    fn adopt(&mut self) {
        if self.next.is_some() || !self.updates.can_retire() {
            return;
        }
        if let Some(mut next) = self.updates.try_recv() {
            next.inherit(&self.current);
            self.next = Some((next, 0));
        }
    }

    /// Makes the incoming limiter the current one and returns the old.
    fn finish(&mut self) {
        if let Some((next, _)) = self.next.take() {
            let old = std::mem::replace(&mut self.current, next);
            self.updates.retire_with(|| Some(old));
        }
    }

    /// Both limiters on the same input. The new one is not heard until its
    /// delay line has filled; then it fades in. Each side holds its own
    /// ceiling, so their mix holds the higher of the two.
    fn change_over(&mut self, buffers: &mut [&mut [f32]], frames: usize) {
        let Some((next, pos)) = &mut self.next else {
            return;
        };
        let mut copy = self.slices.take();
        for (scratch, buffer) in self.scratch.iter_mut().zip(buffers.iter()) {
            scratch[..frames].copy_from_slice(buffer);
            copy.push(&mut scratch[..frames]);
        }
        self.current.process(buffers);
        next.process(&mut copy);
        let warmup = next.latency();
        let step = 1.0 / self.fade as f32;
        for (old, new) in buffers.iter_mut().zip(copy.iter()) {
            for (n, (sample, &target)) in old.iter_mut().zip(new.iter()).enumerate() {
                let t = ((*pos + n).saturating_sub(warmup) as f32 * step).min(1.0);
                *sample += (target - *sample) * t;
            }
        }
        *pos += frames;
        let done = *pos >= warmup + self.fade;
        self.slices.put_back(copy);
        if done {
            self.finish();
        }
    }

    fn publish(&self, levels: LimiterLevels) {
        self.meters.set(METER_INPUT, levels.input_db);
        self.meters.set(METER_REDUCTION, levels.gain_db);
        self.meters.set(METER_OUTPUT, levels.output_db);
    }
}

impl Processor for LimiterProcessor {
    fn prepare(&mut self, _sample_rate: f64, max_frames: usize, layout: &ChannelLayout) {
        self.scratch = vec![vec![0.0; max_frames]; layout.channels()];
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        let frames = buffers.first().map_or(0, |b| b.len());
        self.adopt();
        let fits = self.scratch.len() == buffers.len()
            && self.scratch.first().is_some_and(|s| s.len() >= frames);
        if self.next.is_some() && fits {
            self.change_over(buffers, frames);
        } else {
            // A block longer than prepared for switches at once.
            self.finish();
            self.current.process(buffers);
        }
        let audible = self.next.as_ref().map_or(&self.current, |(next, _)| next);
        self.publish(audible.levels());
    }

    fn latency(&self) -> usize {
        self.next
            .as_ref()
            .map_or(self.current.latency(), |(next, _)| next.latency())
    }
}
