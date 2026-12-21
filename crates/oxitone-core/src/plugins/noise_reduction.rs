//! Noise reduction for a microphone, with RNNoise (D111).
//!
//! The network state of each channel lives as long as the chain, so that
//! edits keep what it has learnt about the noise: they only send new
//! parameters. It goes first in the input chain, so that everything after it
//! meets a clean signal.

use oxitone_dsp::denoise::Denoiser;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handover::{StateReceiver, StateSender, handover};
use crate::layout::ChannelLayout;
use crate::meters::MeterWriter;
use crate::plugin::{
    ChannelSettings, Plugin, PluginControl, PluginInfo, PluginSettings, SettingsError,
};
use crate::processor::Processor;

/// Meter slot of the probability that the input holds speech, in percent.
pub const METER_VOICE: usize = 0;

/// Crossfade between the undelayed input and the denoised signal when the
/// plugin is switched.
const FADE_SECONDS: f64 = 0.01;

/// What the user sets; one value per channel group.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoiseReductionSettings {
    /// Share of the denoised signal in the output, 0 to 1.
    pub strength: f64,
}

impl Default for NoiseReductionSettings {
    fn default() -> Self {
        NoiseReductionSettings { strength: 1.0 }
    }
}

impl NoiseReductionSettings {
    /// The settings held to their ranges.
    pub fn clamped(&self) -> Self {
        NoiseReductionSettings {
            strength: self.strength.clamp(0.0, 1.0),
        }
    }
}

pub struct NoiseReduction;

impl NoiseReduction {
    pub const INFO: PluginInfo = PluginInfo {
        id: "noise_reduction",
        name: "Noise reduction",
        settings_version: 1,
        bypassed_by_default: true,
    };
}

impl Plugin for NoiseReduction {
    fn info(&self) -> PluginInfo {
        Self::INFO
    }

    fn default_settings(&self) -> Box<dyn PluginSettings> {
        Box::new(NoiseReductionSettings::default())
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
        let settings: NoiseReductionSettings = serde_json::from_value(value)?;
        Ok(Box::new(settings.clamped()))
    }

    fn accepts(&self, settings: &dyn PluginSettings) -> bool {
        settings.as_any().is::<NoiseReductionSettings>()
    }

    fn instantiate(
        &self,
        sample_rate: f64,
        layout: &ChannelLayout,
        initial: ChannelSettings<'_>,
        meters: MeterWriter,
    ) -> (Box<dyn Processor>, Box<dyn PluginControl>) {
        let mut denoiser = Denoiser::new(sample_rate.round() as u32, layout.channels());
        let latency = denoiser.latency();
        let (sender, updates) = handover();
        let mut control = Control {
            latency,
            enabled: false,
            strength: vec![1.0; layout.channels()],
            sender,
        };
        let params = control.build(initial);
        params.apply_strength(&mut denoiser);
        // Long enough to flush what was left when the denoiser went to sleep.
        let warmup = 2 * latency;
        let processor = NoiseReductionProcessor {
            denoiser,
            // A new chain starts in its state, with nothing to fade from.
            mix: if params.enabled { 1.0 } else { 0.0 },
            warm: if params.enabled { warmup } else { 0 },
            warmup,
            step: (1.0 / (sample_rate * FADE_SECONDS)) as f32,
            params: Box::new(params),
            updates,
            meters,
            scratch: Vec::new(),
        };
        (Box::new(processor), Box::new(control))
    }
}

struct Params {
    enabled: bool,
    /// Per channel.
    strength: Vec<f32>,
}

impl Params {
    fn apply_strength(&self, denoiser: &mut Denoiser) {
        for (channel, &strength) in self.strength.iter().enumerate() {
            denoiser.set_strength(channel, strength);
        }
    }
}

struct Control {
    latency: usize,
    enabled: bool,
    /// The strengths last seen, kept for a bypass, which carries none.
    strength: Vec<f32>,
    sender: StateSender<Params>,
}

impl Control {
    fn build(&mut self, settings: ChannelSettings<'_>) -> Params {
        self.enabled = false;
        if let ChannelSettings::Groups {
            groups,
            channel_group,
        } = settings
        {
            self.enabled = true;
            for (strength, &group) in self.strength.iter_mut().zip(channel_group) {
                *strength = groups
                    .get(group)
                    .and_then(|s| s.as_any().downcast_ref::<NoiseReductionSettings>())
                    .map_or(1.0, |s| s.clamped().strength as f32);
            }
        }
        Params {
            enabled: self.enabled,
            strength: self.strength.clone(),
        }
    }
}

impl PluginControl for Control {
    fn apply(&mut self, settings: ChannelSettings<'_>) {
        let params = self.build(settings);
        self.sender.send(Box::new(params));
    }

    fn latency(&self) -> usize {
        if self.enabled { self.latency } else { 0 }
    }
}

/// The real-time side.
pub struct NoiseReductionProcessor {
    denoiser: Denoiser,
    params: Box<Params>,
    updates: StateReceiver<Params>,
    meters: MeterWriter,
    /// How much of the denoised signal is heard in place of the undelayed
    /// input: 0 bypassed, 1 on.
    mix: f32,
    /// Change of `mix` per frame.
    step: f32,
    /// Frames run unheard since switching on, up to `warmup`.
    warm: usize,
    warmup: usize,
    /// The undelayed input during a switch, one buffer per channel.
    scratch: Vec<Vec<f32>>,
}

impl NoiseReductionProcessor {
    /// Denoises while crossfading from or to the undelayed input.
    fn switch(&mut self, buffers: &mut [&mut [f32]], frames: usize) {
        for (scratch, buffer) in self.scratch.iter_mut().zip(buffers.iter()) {
            scratch[..frames].copy_from_slice(buffer);
        }
        self.denoiser.process(buffers);
        let enabled = self.params.enabled;
        let step = if enabled { self.step } else { -self.step };
        // Frames of this block before the fade in may start.
        let wait = if enabled { self.warmup - self.warm } else { 0 };
        let start = self.mix;
        let mix_at =
            |n: usize| (start + (n + 1).saturating_sub(wait) as f32 * step).clamp(0.0, 1.0);
        for (buffer, input) in buffers.iter_mut().zip(&self.scratch) {
            for (n, (sample, &input)) in buffer.iter_mut().zip(input).enumerate() {
                *sample = input + mix_at(n) * (*sample - input);
            }
        }
        self.mix = mix_at(frames.saturating_sub(1));
        self.warm = (self.warm + frames).min(self.warmup);
    }
}

impl Processor for NoiseReductionProcessor {
    fn prepare(&mut self, _sample_rate: f64, max_frames: usize, layout: &ChannelLayout) {
        self.scratch = vec![vec![0.0; max_frames]; layout.channels()];
    }

    fn process(&mut self, buffers: &mut [&mut [f32]]) {
        if self.updates.swap_latest(&mut self.params) {
            self.params.apply_strength(&mut self.denoiser);
        }
        let frames = buffers.first().map_or(0, |b| b.len());
        let target = if self.params.enabled { 1.0 } else { 0.0 };
        if self.mix == target {
            if !self.params.enabled {
                self.warm = 0;
                return;
            }
            self.denoiser.process(buffers);
        } else if self.scratch.first().is_some_and(|s| s.len() >= frames) {
            self.switch(buffers, frames);
        } else {
            // A block longer than prepared for switches at once.
            self.mix = target;
            return;
        }
        let voice = if self.mix > 0.0 {
            100.0 * self.denoiser.voice()
        } else {
            0.0
        };
        self.meters.set(METER_VOICE, voice);
    }

    fn latency(&self) -> usize {
        if self.params.enabled {
            self.denoiser.latency()
        } else {
            0
        }
    }
}
